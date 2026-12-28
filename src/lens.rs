//! `lens(f)`: a Lua function run by the gpu, once for every pixel of the
//! finished picture (guide/lens.md).
//!
//! silt compiles straight to bytecode, so that is what is translated. On the
//! Lua thread `gather` takes the function as a [`Snippet`] (its bytecode, and
//! copies of the numbers it closes over), with every Lua function it calls,
//! and `build` walks the bytecode with a stack of WGSL expressions in place of
//! values. Only the wgsl and its numbers go to main (`LensLook`), where
//! `Glass` makes a pipeline of them.
//!
//! The numbers it uses from outside become uniforms (`Src`): `tick` reads them
//! after every `loop()` and sends the ones that changed, with nothing rebuilt.
//!
//! What a gpu can't do is an error at `lens(f)`: tables, strings, making
//! functions, changing globals, recursion. Every loop stops at `LOOP_CAP`.

use silt_lua::{
    gc_arena::Gc,
    lua::VM,
    snippet::{Snippet, SnippetConst, SnippetError, SnippetProto},
    value::{ExVal, Value},
};
use std::collections::{BTreeMap, HashMap};

/// The most turns any one loop takes: a loop that never ends would hang the
/// gpu, and take the desktop with it.
pub const LOOP_CAP: u32 = 256;
/// How many numbers, vectors or switches from outside a lens may use.
pub const MAX_VALS: usize = 64;

/// What main needs to draw through a lens.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum LensLook {
    Off,
    Set { wgsl: String, vals: Vec<[f32; 4]> },
    /// New numbers for the one that's set.
    Vals(Vec<[f32; 4]>),
}

// ---------------------------------------------------------------- the Lua side

/// A function and every Lua function it calls, out of the VM.
pub struct Program {
    main: Snippet,
    fns: BTreeMap<String, Snippet>,
    vals: BTreeMap<String, ExVal>,
    /// Names that are nothing at all in the cart.
    missing: Vec<String>,
}

/// Where a uniform's value comes from.
#[derive(Clone, Debug, PartialEq)]
enum Src {
    Global(String),
    /// A function's (`""` the lens itself) captured local.
    Captured(String, usize),
}

fn extract<'gc>(vm: &VM<'gc>, name: &str, f: &Value<'gc>) -> Result<Snippet, String> {
    Snippet::extract(vm, f).map_err(|e| match e {
        SnippetError::NotAFunction => "expected a function".to_string(),
        SnippetError::EscapingReference(_) => format!(
            "{}uses a local function or table from outside it: functions it calls must be global, and tables can't be used",
            within(name)
        ),
        e => format!("{}{e}", within(name)),
    })
}

fn within(name: &str) -> String {
    if name.is_empty() {
        String::new()
    } else {
        format!("in '{name}': ")
    }
}

/// Take `f`, and all it needs, out of the VM.
pub fn gather<'gc>(vm: &VM<'gc>, f: &Value<'gc>) -> Result<Program, String> {
    let mut p = Program {
        main: extract(vm, "", f)?,
        fns: BTreeMap::new(),
        vals: BTreeMap::new(),
        missing: vec![],
    };
    let mut todo = vec![p.main.clone()];
    while let Some(s) = todo.pop() {
        p.vals.extend(s.value_globals);
        for name in s.ref_globals {
            if p.fns.contains_key(&name) {
                continue;
            }
            let v = vm.globals.borrow().get_str(&name).copied();
            match v {
                Some(v @ Value::Closure(_)) => {
                    let s = extract(vm, &name, &v)?;
                    p.fns.insert(name, s.clone());
                    todo.push(s);
                }
                Some(Value::Nil) | None => p.missing.push(name),
                Some(_) => {}
            }
        }
    }
    Ok(p)
}

impl Program {
    fn value(&self, src: &Src) -> Option<&ExVal> {
        match src {
            Src::Global(n) => self.vals.get(n),
            Src::Captured(f, i) if f.is_empty() => self.main.upvalues.get(*i),
            Src::Captured(f, i) => self.fns.get(f)?.upvalues.get(*i),
        }
    }
}

/// A value as a uniform, with its type. None for what a lens can't take.
fn uniform(v: &ExVal) -> Option<(Ty, [f32; 4])> {
    Some(match v {
        ExVal::Integer(i) => (Ty::F, [*i as f32, 0., 0., 0.]),
        ExVal::Number(n) => (Ty::F, [*n as f32, 0., 0., 0.]),
        ExVal::Bool(b) => (Ty::B, [*b as u8 as f32, 0., 0., 0.]),
        ExVal::Vec2(v) => (Ty::V(2), [v.0.x, v.0.y, 0., 0.]),
        ExVal::Vec3(v) => (Ty::V(3), [v.0.x, v.0.y, v.0.z, 0.]),
        ExVal::Vec4(v) => (Ty::V(4), v.0.to_array()),
        _ => return None,
    })
}

/// A translated lens: the module, and what fills its uniforms in order.
pub struct Built {
    pub wgsl: String,
    srcs: Vec<(Src, Ty)>,
}

impl Built {
    /// The uniforms as they are now; None if one changed its type, which
    /// takes a new module.
    fn vals(&self, p: &Program) -> Option<Vec<[f32; 4]>> {
        self.srcs
            .iter()
            .map(|(s, t)| {
                let (ty, v) = uniform(p.value(s)?)?;
                (ty == *t).then_some(v)
            })
            .collect()
    }
}

/// The lens a VM has on, kept on its thread.
struct Worn {
    /// The function is global `name`: looked up again, so that a script saved
    /// while it runs changes the lens. Else it's kept in the global `KEPT`.
    name: Option<String>,
    built: Built,
    vals: Vec<[f32; 4]>,
    /// Said once, not sixty times a second.
    failed: Option<String>,
}

thread_local! {
    static WORN: std::cell::RefCell<Option<Worn>> = const { std::cell::RefCell::new(None) };
}

/// The global an unnamed lens is kept under.
pub const KEPT: &str = "_lens";

fn same<'gc>(a: &Value<'gc>, b: &Value<'gc>) -> bool {
    matches!((a, b), (Value::Closure(a), Value::Closure(b))
        if Gc::ptr_eq(*a, *b))
}

/// `lens(f)`: translate it and remember it.
pub fn wear<'gc>(vm: &VM<'gc>, f: &Value<'gc>) -> Result<LensLook, String> {
    let p = gather(vm, f)?;
    let built = build(&p)?;
    let vals = built.vals(&p).unwrap_or_default();
    let name = vm.globals.borrow().iter().find_map(|(k, v)| match k {
        Value::String(k) if k.as_str() != KEPT && same(v, f) => Some(k.as_str().to_string()),
        _ => None,
    });
    let look = LensLook::Set {
        wgsl: built.wgsl.clone(),
        vals: vals.clone(),
    };
    WORN.with(|w| {
        *w.borrow_mut() = Some(Worn {
            name,
            built,
            vals,
            failed: None,
        })
    });
    Ok(look)
}

/// `lens()`.
pub fn doff() {
    WORN.with(|w| *w.borrow_mut() = None);
}

/// After a `loop()`: the numbers that changed. `swapped` when functions may
/// have too, after a script was swapped in: then the lens is translated again,
/// and one that no longer can be is left as it was, with why.
pub fn tick(vm: &VM, swapped: bool) -> Result<Option<LensLook>, String> {
    WORN.with(|w| {
        let mut w = w.borrow_mut();
        let Some(worn) = w.as_mut() else {
            return Ok(None);
        };
        let key = worn.name.as_deref().unwrap_or(KEPT);
        let Some(f) = vm.globals.borrow().get_str(key).copied() else {
            return Ok(None);
        };
        let done = (|| {
            let p = gather(vm, &f)?;
            let now = if swapped { None } else { worn.built.vals(&p) };
            if let Some(now) = now {
                if now == worn.vals {
                    return Ok(None);
                }
                worn.vals = now.clone();
                return Ok(Some(LensLook::Vals(now)));
            }
            let built = build(&p)?;
            let vals = built.vals(&p).unwrap_or_default();
            if built.wgsl == worn.built.wgsl && vals == worn.vals {
                return Ok(None);
            }
            worn.built = built;
            worn.vals = vals.clone();
            Ok(Some(LensLook::Set {
                wgsl: worn.built.wgsl.clone(),
                vals,
            }))
        })();
        match done {
            Err(e) if worn.failed.as_ref() == Some(&e) => Ok(None),
            Err(e) => {
                worn.failed = Some(e);
                Err(worn.failed.clone().unwrap())
            }
            ok => {
                worn.failed = None;
                ok
            }
        }
    })
}

// ------------------------------------------------------------- the translation

/// `want` of a call whose every value is taken.
const MULTIRET: u8 = u8::MAX;

/// silt's `OpCode`, which it doesn't let out: `ops` reads these from its
/// `Debug` form. An instruction a lens has no use for is `Other`.
#[allow(non_camel_case_types, clippy::upper_case_acronyms)]
#[derive(Clone, Debug, PartialEq)]
enum Op {
    CONSTANT { constant: u16 },
    CLOSURE,
    DEFINE_GLOBAL,
    GET_GLOBAL { constant: u16 },
    SET_GLOBAL,
    GET_LOCAL { index: u8 },
    SET_LOCAL { index: u8 },
    GET_UPVALUE { index: u8 },
    SET_UPVALUE,
    GOTO_IF_FALSE(u16),
    GOTO_IF_TRUE(u16),
    POP_AND_GOTO_IF_FALSE(u16),
    FOR_NUMERIC(u16),
    FORLOOP,
    FORWARD(u16),
    REWIND(u16),
    RETURN(u8),
    RETURN_LOCAL { index: u8 },
    POP,
    POPS(u8),
    ADD,
    SUB,
    MULTIPLY,
    DIVIDE,
    NEGATE,
    CONCAT,
    NOT,
    NIL,
    NILS(u8),
    TRUE,
    FALSE,
    EQUAL,
    NOT_EQUAL,
    LESS,
    LESS_EQUAL,
    GREATER,
    GREATER_EQUAL,
    /// How many arguments, and how many values are taken.
    CALL(u8, u8),
    TAILCALL(u8),
    NEED,
    TABLE,
    TABLE_GET_BY_CONSTANT { constant: u16 },
    TABLE_SET,
    METHOD_GET { constant: u16 },
    INCREMENT { index: u8 },
    MODULUS,
    POWER,
    FLOOR_DIVIDE,
    FOR_GENERIC,
    RETURN_OPEN(u8),
    Other(String),
}

fn ops(p: &SnippetProto) -> Vec<Op> {
    p.code.iter().map(|o| op_of(&format!("{o:?}"))).collect()
}

fn op_of(s: &str) -> Op {
    let name = s.split(['(', ' ']).next().unwrap_or("");
    let n: Vec<u16> = s[name.len()..]
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|n| n.parse().ok())
        .collect();
    let a = n.first().copied().unwrap_or(0);
    let (constant, index) = (a, a as u8);
    match name {
        "CONSTANT" => Op::CONSTANT { constant },
        "CLOSURE" => Op::CLOSURE,
        "DEFINE_GLOBAL" => Op::DEFINE_GLOBAL,
        "GET_GLOBAL" => Op::GET_GLOBAL { constant },
        "SET_GLOBAL" => Op::SET_GLOBAL,
        "GET_LOCAL" => Op::GET_LOCAL { index },
        "SET_LOCAL" => Op::SET_LOCAL { index },
        "GET_UPVALUE" => Op::GET_UPVALUE { index },
        "SET_UPVALUE" => Op::SET_UPVALUE,
        "GOTO_IF_FALSE" => Op::GOTO_IF_FALSE(a),
        "GOTO_IF_TRUE" => Op::GOTO_IF_TRUE(a),
        "POP_AND_GOTO_IF_FALSE" => Op::POP_AND_GOTO_IF_FALSE(a),
        "FOR_NUMERIC" => Op::FOR_NUMERIC(a),
        "FORLOOP" => Op::FORLOOP,
        "FORWARD" => Op::FORWARD(a),
        "REWIND" => Op::REWIND(a),
        "RETURN" => Op::RETURN(index),
        "RETURN_LOCAL" => Op::RETURN_LOCAL { index },
        "RETURN_OPEN" => Op::RETURN_OPEN(index),
        "POP" => Op::POP,
        "POPS" => Op::POPS(index),
        "ADD" => Op::ADD,
        "SUB" => Op::SUB,
        "MULTIPLY" => Op::MULTIPLY,
        "DIVIDE" => Op::DIVIDE,
        "NEGATE" => Op::NEGATE,
        "CONCAT" => Op::CONCAT,
        "NOT" => Op::NOT,
        "NIL" => Op::NIL,
        "NILS" => Op::NILS(index),
        "TRUE" => Op::TRUE,
        "FALSE" => Op::FALSE,
        "EQUAL" => Op::EQUAL,
        "NOT_EQUAL" => Op::NOT_EQUAL,
        "LESS" => Op::LESS,
        "LESS_EQUAL" => Op::LESS_EQUAL,
        "GREATER" => Op::GREATER,
        "GREATER_EQUAL" => Op::GREATER_EQUAL,
        "CALL" => Op::CALL(index, n.get(1).copied().unwrap_or(0) as u8),
        "TAILCALL" => Op::TAILCALL(index),
        "NEED" => Op::NEED,
        "NEW_TABLE" | "TABLE_BUILD" | "TABLE_INSERT" | "TABLE_GET" | "TABLE_GET_FROM"
        | "LENGTH" => Op::TABLE,
        "TABLE_GET_BY_CONSTANT" => Op::TABLE_GET_BY_CONSTANT { constant },
        "TABLE_SET" => Op::TABLE_SET,
        "METHOD_GET" => Op::METHOD_GET { constant },
        "INCREMENT" => Op::INCREMENT { index },
        "MODULUS" => Op::MODULUS,
        "POWER" => Op::POWER,
        "FLOOR_DIVIDE" => Op::FLOOR_DIVIDE,
        "FOR_GENERIC" => Op::FOR_GENERIC,
        _ => Op::Other(name.to_string()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Ty {
    F,
    B,
    /// 2, 3 or 4 numbers.
    V(u8),
    /// The picture, which is only ever called.
    Pic,
}

impl Ty {
    fn wgsl(self) -> &'static str {
        match self {
            Ty::B => "bool",
            Ty::V(2) => "vec2<f32>",
            Ty::V(3) => "vec3<f32>",
            Ty::V(_) => "vec4<f32>",
            _ => "f32",
        }
    }
    fn lua(self) -> &'static str {
        match self {
            Ty::F => "a number",
            Ty::B => "true or false",
            Ty::V(2) => "a vec2",
            Ty::V(3) => "a vec3",
            Ty::V(_) => "a vec4",
            Ty::Pic => "the picture",
        }
    }
}

/// What stands for a Lua value while the bytecode is walked.
#[derive(Clone, Debug)]
enum V {
    Nil,
    /// A WGSL expression, always a name or a literal: every step gets a `let`.
    X(String, Ty),
    Lit(f64),
    /// `c and x`: `x` if the condition holds. Only `or` can take it further.
    When(String, String, Ty),
    Str(String),
    /// `math`
    Lib,
    Fn(String),
    Method(String),
}

#[derive(Clone)]
struct Slot {
    v: V,
    /// A `var` of the module, as a branch or a loop assigns to it.
    var: bool,
}

type Res<T> = Result<T, String>;

fn num(n: f64) -> Res<String> {
    let f = n as f32;
    if !f.is_finite() {
        return Err(format!("{n} is not a number a gpu can hold"));
    }
    Ok(if f < 0. { format!("({f:?}f)") } else { format!("{f:?}f") })
}

struct Made {
    name: String,
    ret: Option<Ty>,
}

struct Tr<'p> {
    p: &'p Program,
    srcs: Vec<(Src, Ty)>,
    /// Finished functions.
    fns: String,
    made: HashMap<(String, Vec<Ty>), Made>,
    n: usize,
}

/// One function being walked.
struct Walk<'s> {
    code: std::rc::Rc<Vec<Op>>,
    /// `""` for the lens itself.
    name: String,
    snip: &'s Snippet,
    ret: Option<Ty>,
    /// Loops with `while` and `repeat`: where each starts, and its REWIND.
    heads: HashMap<usize, usize>,
}

#[derive(Clone, Copy)]
struct Loop {
    /// Where `break` goes.
    exit: usize,
    is_while: bool,
}

pub fn build(p: &Program) -> Res<Built> {
    let mut t = Tr {
        p,
        srcs: vec![],
        fns: String::new(),
        made: HashMap::new(),
        n: 0,
    };
    if p.main.arity() > 3 {
        return Err("a lens takes at most three arguments: where, the picture, and its size".into());
    }
    let args = [Ty::V(2), Ty::Pic, Ty::V(2)];
    t.function("", &p.main, &args[..p.main.arity() as usize])?;
    let call = ["at", "u.size"];
    let args = match p.main.arity() {
        0 => "",
        1 | 2 => call[0],
        _ => "at, u.size",
    };
    let wgsl = format!(
        "{HEAD}\n{}\n@fragment\nfn fs(in: Frag) -> @location(0) vec4<f32> {{\n\
         \tlet at = in.uv;\n\tseed = fract(sin(dot(in.pos.xy, vec2<f32>(12.9898, 78.233)) + fract(u.time) * 91.7) * 43758.547);\n\
         \treturn vec4<f32>(shown(lens_main({args})), 1.0);\n}}\n",
        t.fns
    );
    Ok(Built { wgsl, srcs: t.srcs })
}

const HEAD: &str = r#"struct U {
	size: vec2<f32>,
	time: f32,
	pad: f32,
	v: array<vec4<f32>, 64>,
};
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var t_pic: texture_2d<f32>;
@group(0) @binding(2) var s_pic: sampler;
var<private> seed: f32;

struct Frag {
	@builtin(position) pos: vec4<f32>,
	@location(0) uv: vec2<f32>,
};
@vertex
fn vs(@builtin(vertex_index) i: u32) -> Frag {
	let p = vec2<f32>(f32(i & 1u), f32(i >> 1u));
	var out: Frag;
	out.pos = vec4<f32>(p * 2. - 1., 0., 1.);
	out.uv = vec2<f32>(p.x, 1. - p.y);
	return out;
}
fn pic(at: vec2<f32>) -> vec3<f32> {
	let c = textureSampleLevel(t_pic, s_pic, at, 0.).rgb;
	if (!SRGB) { return c; }
	return select(1.055 * pow(c, vec3<f32>(1. / 2.4)) - 0.055, c * 12.92, c <= vec3<f32>(0.0031308));
}
fn shown(c: vec3<f32>) -> vec3<f32> {
	let s = clamp(c, vec3<f32>(0.), vec3<f32>(1.));
	if (!SRGB) { return c; }
	return select(pow((s + 0.055) / 1.055, vec3<f32>(2.4)), s / 12.92, s <= vec3<f32>(0.04045));
}
fn rnd() -> f32 {
	seed = fract(sin(seed * 78.233 + 12.9898) * 43758.547);
	return seed;
}
fn lua_pow(a: f32, b: f32) -> f32 {
	let odd = abs(b) % 2. == 1.;
	return pow(abs(a), b) * select(1., -1., a < 0. && odd);
}
"#;

/// The math that is one WGSL function of one argument, any type but bool.
fn plain(name: &str) -> Option<&'static str> {
    Some(match name {
        "sin" => "sin",
        "cos" => "cos",
        "tan" => "tan",
        "asin" => "asin",
        "acos" => "acos",
        "sqrt" => "sqrt",
        "exp" => "exp",
        "abs" => "abs",
        "flr" | "floor" => "floor",
        "ceil" => "ceil",
        "deg" => "degrees",
        "rad" => "radians",
        _ => return None,
    })
}

impl<'p> Tr<'p> {
    fn id(&mut self, c: char) -> String {
        self.n += 1;
        format!("{c}{}", self.n)
    }

    /// Give an expression a name.
    fn set(&mut self, out: &mut String, e: String, t: Ty) -> V {
        let n = self.id('t');
        out.push_str(&format!("let {n} = {e};\n"));
        V::X(n, t)
    }

    fn uniform(&mut self, src: Src, what: &str) -> Res<V> {
        let v = self.p.value(&src);
        let Some((ty, _)) = v.and_then(uniform) else {
            return Err(match v {
                Some(ExVal::Table(_)) => format!("{what} is a table, which a lens can't use"),
                Some(ExVal::Nil) | None => format!("{what} is nil"),
                _ => format!("{what} is not a number, a vector or true/false"),
            });
        };
        let i = match self.srcs.iter().position(|s| s.0 == src) {
            Some(i) => i,
            None if self.srcs.len() == MAX_VALS => {
                return Err(format!("it uses more than {MAX_VALS} values from outside"));
            }
            None => {
                self.srcs.push((src, ty));
                self.srcs.len() - 1
            }
        };
        Ok(match ty {
            Ty::F => V::X(format!("u.v[{i}].x"), ty),
            Ty::B => V::X(format!("(u.v[{i}].x > 0.)"), ty),
            Ty::V(2) => V::X(format!("u.v[{i}].xy"), ty),
            Ty::V(3) => V::X(format!("u.v[{i}].xyz"), ty),
            _ => V::X(format!("u.v[{i}]"), ty),
        })
    }

    /// Translate one function for these argument types; the lens itself has
    /// no name, and always gives back a colour.
    fn function(&mut self, name: &str, snip: &Snippet, args: &[Ty]) -> Res<(String, Ty)> {
        let key = (name.to_string(), args.to_vec());
        if let Some(m) = self.made.get(&key) {
            return match m.ret {
                Some(t) => Ok((m.name.clone(), t)),
                None => Err(format!("'{name}' calls itself, which a gpu can't do")),
            };
        }
        let id = if name.is_empty() {
            "lens_main".to_string()
        } else {
            let plain: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
            format!("{}_{plain}", self.id('f'))
        };
        self.made.insert(key.clone(), Made { name: id.clone(), ret: None });
        let r = self.body(name, snip, args, &id);
        let ret = r.map_err(|e| {
            // the innermost function says where
            if e.starts_with("in '") {
                e
            } else {
                format!("{}{e}", within(name))
            }
        })?;
        self.made.get_mut(&key).unwrap().ret = Some(ret);
        Ok((id, ret))
    }

    fn body(&mut self, name: &str, snip: &Snippet, args: &[Ty], id: &str) -> Res<Ty> {
        if snip.is_variadic() {
            return Err("it takes '...', which a lens can't use".into());
        }
        let code = std::rc::Rc::new(ops(&snip.proto));
        let mut heads = HashMap::new();
        for (i, op) in code.iter().enumerate() {
            if let Op::REWIND(n) = op {
                heads.insert(i + 1 - *n as usize, i);
            }
        }
        // the function, its arguments, and the one value it starts by dropping
        let nil = Slot { v: V::Nil, var: false };
        let mut stack = vec![nil.clone()];
        let mut params = vec![];
        for i in 0..snip.arity() as usize {
            let v = match args.get(i) {
                None => V::Nil,
                Some(Ty::Pic) => V::X("pic".into(), Ty::Pic),
                Some(t) => {
                    let n = self.id('a');
                    params.push(format!("{n}: {}", t.wgsl()));
                    V::X(n, *t)
                }
            };
            stack.push(Slot { v, var: false });
        }
        stack.push(nil);
        let mut w = Walk {
            name: name.to_string(),
            snip,
            code: code.clone(),
            ret: None,
            heads,
        };
        let mut out = String::new();
        let ended = self.walk(&mut w, 0, code.len(), &mut stack, &mut out, None)?;
        let Some(ret) = w.ret else {
            return Err("it never returns anything".into());
        };
        if !ended {
            return Err("it has a way through that returns nothing".into());
        }
        // both ways of a last `if` may return, which WGSL can't see
        if !out.trim_end().rsplit('\n').next().unwrap_or("").starts_with("return") {
            out.push_str(&format!("return {}();\n", ret.wgsl()));
        }
        self.fns.push_str(&format!(
            "fn {id}({}) -> {} {{\n{out}}}\n",
            params.join(", "),
            ret.wgsl()
        ));
        Ok(ret)
    }

    /// The slots below `height` that this stretch of code assigns to become
    /// `var`s, so both ways out of it see the change.
    fn hoist(
        &mut self,
        code: &[Op],
        stack: &mut [Slot],
        out: &mut String,
    ) -> Res<()> {
        for op in code {
            let (Op::SET_LOCAL { index } | Op::INCREMENT { index }) = op else {
                continue;
            };
            let Some(s) = stack.get_mut(*index as usize) else {
                continue;
            };
            if s.var {
                continue;
            }
            let (e, t) = match &s.v {
                V::Nil => {
                    return Err(
                        "a local changed in an if or a loop needs a starting value".into()
                    )
                }
                v => self.x(v)?,
            };
            if t == Ty::Pic {
                return Err("the picture can't be replaced".into());
            }
            let n = self.id('v');
            out.push_str(&format!("var {n}: {} = {e};\n", t.wgsl()));
            *s = Slot { v: V::X(n, t), var: true };
        }
        Ok(())
    }

    /// A value as an expression.
    fn x(&self, v: &V) -> Res<(String, Ty)> {
        Ok(match v {
            V::X(e, t) => (e.clone(), *t),
            V::Lit(n) => (num(*n)?, Ty::F),
            V::Nil => return Err("nil is used as a value".into()),
            V::When(..) => {
                return Err("'c and x' needs an 'or y' after it".into());
            }
            V::Str(_) => return Err("strings can't be used in a lens".into()),
            V::Lib => return Err("'math' is used as a value".into()),
            V::Fn(n) => return Err(format!("the function '{n}' is used as a value")),
            V::Method(n) => return Err(format!("the method '{n}' is used as a value")),
        })
    }

    fn number(&self, v: &V, what: &str) -> Res<String> {
        match self.x(v)? {
            (e, Ty::F) => Ok(e),
            (_, t) => Err(format!("{what} wants a number, not {}", t.lua())),
        }
    }

    /// Lua's idea of true: anything but false and nil.
    fn truth(&self, v: &V) -> Res<String> {
        Ok(match v {
            V::X(e, Ty::B) => e.clone(),
            V::When(c, ..) => c.clone(),
            V::Nil => "false".into(),
            _ => "true".into(),
        })
    }

    /// Walk `code[ip..end]`. True when it can't be left at the bottom: every
    /// way through returned or broke out of a loop.
    fn walk(
        &mut self,
        w: &mut Walk,
        mut ip: usize,
        end: usize,
        stack: &mut Vec<Slot>,
        out: &mut String,
        lp: Option<Loop>,
    ) -> Res<bool> {
        let snip = w.snip;
        let code = w.code.clone();
        let start = ip;
        macro_rules! push {
            ($v:expr) => {{
                let v = $v;
                stack.push(Slot { v, var: false })
            }};
        }
        macro_rules! pop {
            () => {
                stack.pop().ok_or("its bytecode makes no sense")?.v
            };
        }
        while ip < end {
            // a `while` (this walk may itself be the one it starts)
            if let Some(&back) = w.heads.get(&ip).filter(|b| **b < end && (ip != start || lp.map_or(true, |l| l.exit != **b + 1))) {
                // a `while` leaves from its top, to just past its end
                let leaves = |(i, o): (usize, &Op)| matches!(o, Op::POP_AND_GOTO_IF_FALSE(n) if ip + i + 1 + *n as usize == back + 1);
                if !code[ip..back].iter().enumerate().any(leaves) {
                    return Err("'repeat' can't be used in a lens: use 'while' or 'for'".into());
                }
                self.hoist(&code[ip..back], stack, out)?;
                let n = self.id('n');
                out.push_str(&format!("for (var {n} = 0; {n} < {LOOP_CAP}; {n}++) {{\n"));
                let inner = Loop { exit: back + 1, is_while: true };
                self.walk(w, ip, back, &mut stack.clone(), out, Some(inner))?;
                out.push_str("}\n");
                ip = back + 1;
                continue;
            }
            let op = &code[ip];
            ip += 1;
            match op {
                Op::CONSTANT { constant } => push!(constant_of(&snip.proto, *constant)?),
                Op::NIL => push!(V::Nil),
                Op::NILS(n) => {
                    for _ in 0..*n {
                        push!(V::Nil);
                    }
                }
                Op::TRUE => push!(V::X("true".into(), Ty::B)),
                Op::FALSE => push!(V::X("false".into(), Ty::B)),
                Op::NEED => {}
                Op::POP => {
                    pop!();
                }
                Op::POPS(n) => {
                    for _ in 0..*n {
                        pop!();
                    }
                }
                // RETURN(1) always follows it
                Op::GET_LOCAL { index } | Op::RETURN_LOCAL { index } => {
                    let s = stack.get(*index as usize).ok_or("its bytecode makes no sense")?.clone();
                    match s {
                        // as it is now, not as it is when this is used
                        Slot { v: V::X(e, t), var: true } => push!(self.set(out, e, t)),
                        s => push!(s.v),
                    }
                }
                Op::SET_LOCAL { index } => {
                    let v = pop!();
                    let s = stack.get(*index as usize).ok_or("its bytecode makes no sense")?.clone();
                    match (&s.v, s.var) {
                        (V::X(e, t), true) => {
                            let (new, ty) = self.x(&v)?;
                            if ty != *t {
                                return Err(format!(
                                    "a local that is {} is set to {} in an if or a loop",
                                    t.lua(),
                                    ty.lua()
                                ));
                            }
                            out.push_str(&format!("{e} = {new};\n"));
                        }
                        _ => stack[*index as usize].v = v,
                    }
                }
                Op::GET_UPVALUE { index } => {
                    let src = Src::Captured(w.name.clone(), *index as usize);
                    push!(self.uniform(src, "a local from outside it")?)
                }
                Op::GET_GLOBAL { constant } => {
                    let name = name_of(&snip.proto, *constant)?;
                    push!(self.global(&name)?)
                }
                Op::SET_GLOBAL | Op::DEFINE_GLOBAL => {
                    return Err("it sets a global: a lens can only read them. Did you forget 'local'?".into());
                }
                Op::SET_UPVALUE => {
                    return Err("it sets a local from outside it: a lens can only read them".into());
                }
                Op::ADD | Op::SUB | Op::MULTIPLY | Op::DIVIDE | Op::MODULUS
                | Op::POWER | Op::FLOOR_DIVIDE => {
                    let b = pop!();
                    let a = pop!();
                    push!(self.arith(op, a, b, out)?)
                }
                Op::NEGATE => match pop!() {
                    V::Lit(n) => push!(V::Lit(-n)),
                    v => match self.x(&v)? {
                        (_, Ty::B) => return Err("'-' wants a number, not true or false".into()),
                        (e, t) => push!(self.set(out, format!("-{e}"), t)),
                    },
                },
                Op::NOT => {
                    let v = pop!();
                    let c = self.truth(&v)?;
                    push!(self.set(out, format!("!{c}"), Ty::B))
                }
                Op::EQUAL | Op::NOT_EQUAL | Op::LESS | Op::LESS_EQUAL
                | Op::GREATER | Op::GREATER_EQUAL => {
                    let b = pop!();
                    let a = pop!();
                    push!(self.compare(op, a, b, out)?)
                }
                Op::TABLE_GET_BY_CONSTANT { constant } => {
                    let key = name_of(&snip.proto, *constant)?;
                    match pop!() {
                        V::Lib => push!(match key.as_str() {
                            "pi" => V::Lit(std::f64::consts::PI),
                            _ => V::Fn(format!("math.{key}")),
                        }),
                        v => match self.x(&v)? {
                            (e, Ty::V(n)) => {
                                let at = "xyzw".find(key.as_str()).filter(|_| key.len() == 1);
                                if at.map_or(true, |i| i >= n as usize) {
                                    return Err(format!("'{key}' is not a field of vec{n}"));
                                }
                                push!(self.set(out, format!("{e}.{key}"), Ty::F))
                            }
                            (_, t) => return Err(format!("'.{key}' of {}", t.lua())),
                        },
                    }
                }
                Op::TABLE_SET => {
                    return Err("tables and a vector's fields can't be set: make a new vector".into());
                }
                Op::METHOD_GET { constant } => {
                    let v = pop!();
                    push!(V::Method(name_of(&snip.proto, *constant)?));
                    push!(v)
                }
                Op::CALL(n, want) => {
                    let got = self.call(*n, stack, out)?;
                    if *want > 1 && *want != MULTIRET && got.len() < *want as usize {
                        return Err(format!("a call gives {} value, but {want} are taken", got.len()));
                    }
                    let keep = if *want > 1 && *want != MULTIRET { *want } else { 1 };
                    for v in got.into_iter().take(keep as usize) {
                        push!(v);
                    }
                }
                // the RETURN after it does the returning
                Op::TAILCALL(n) => {
                    let v = self.call(*n, stack, out)?.swap_remove(0);
                    push!(v)
                }
                Op::RETURN(n) | Op::RETURN_OPEN(n) => {
                    let mut vals = vec![];
                    for _ in 0..*n {
                        vals.insert(0, pop!());
                    }
                    self.give(w, vals, out)?;
                    return Ok(true);
                }
                Op::GOTO_IF_FALSE(n) | Op::GOTO_IF_TRUE(n) => {
                    let to = ip + *n as usize;
                    if to > end || !matches!(code.get(ip), Some(Op::POP)) {
                        return Err("it has a jump a lens can't follow".into());
                    }
                    let a = pop!();
                    let height = stack.len();
                    // pure, so both sides are simply worked out
                    if self.walk(w, ip + 1, to, stack, out, None)? || stack.len() != height + 1 {
                        return Err("it has a jump a lens can't follow".into());
                    }
                    let b = pop!();
                    let and = matches!(op, Op::GOTO_IF_FALSE(_));
                    push!(self.either(and, a, b, out)?);
                    ip = to;
                }
                Op::POP_AND_GOTO_IF_FALSE(n) => {
                    let to = ip + *n as usize;
                    let v = pop!();
                    let c = self.truth(&v)?;
                    if let Some(l) = lp.filter(|l| l.is_while && l.exit == to) {
                        debug_assert!(l.exit > end);
                        out.push_str(&format!("if (!{c}) {{ break; }}\n"));
                        continue;
                    }
                    if to > end {
                        return Err("it has a jump a lens can't follow".into());
                    }
                    // an else: the first half ends by jumping over it
                    let (first, last) = match code[to - 1] {
                        Op::FORWARD(m) if m > 0 && to > ip && to + m as usize <= end => {
                            (to - 1, to + m as usize)
                        }
                        _ => (to, to),
                    };
                    self.hoist(&code[ip..last], stack, out)?;
                    out.push_str(&format!("if ({c}) {{\n"));
                    let a = self.walk(w, ip, first, &mut stack.clone(), out, lp)?;
                    let mut b = false;
                    if last > to {
                        out.push_str("} else {\n");
                        b = self.walk(w, to, last, &mut stack.clone(), out, lp)?;
                    }
                    out.push_str("}\n");
                    if a && b {
                        return Ok(true);
                    }
                    ip = last;
                }
                Op::FOR_NUMERIC(n) => {
                    // the loop's own POPS(3) is at `exit`, and `break` goes past it
                    let exit = ip + *n as usize;
                    if exit > end || !matches!(code[exit - 1], Op::FORLOOP) {
                        return Err("it has a loop a lens can't follow".into());
                    }
                    self.hoist(&code[ip..exit], stack, out)?;
                    let h = stack.len();
                    let mut e = vec![];
                    for i in [3, 2, 1] {
                        e.push(self.number(&stack[h - i].v, "'for'")?);
                    }
                    let (n, i) = (self.id('n'), self.id('i'));
                    let past = match &stack[h - 1].v {
                        V::Lit(s) if *s >= 0. => format!("{i} > {}", e[1]),
                        V::Lit(_) => format!("{i} < {}", e[1]),
                        _ => format!("select({i} > {}, {i} < {}, {} < 0.)", e[1], e[1], e[2]),
                    };
                    out.push_str(&format!(
                        "for (var {n} = 0; {n} < {LOOP_CAP}; {n}++) {{\nlet {i} = {} + f32({n}) * {};\nif ({past}) {{ break; }}\n",
                        e[0], e[2]
                    ));
                    let mut inside = stack.clone();
                    inside.push(Slot { v: V::X(i, Ty::F), var: false });
                    let l = Loop { exit: exit + 1, is_while: false };
                    self.walk(w, ip, exit - 1, &mut inside, out, Some(l))?;
                    out.push_str("}\n");
                    ip = exit;
                }
                Op::FORWARD(0) => {}
                Op::FORWARD(n) if lp.is_some_and(|l| l.exit == ip + *n as usize) => {
                    out.push_str("break;\n");
                    return Ok(true);
                }
                Op::FOR_GENERIC => {
                    return Err("only 'for i = a, b' loops can be used in a lens".into());
                }
                Op::TABLE => {
                    return Err("tables can't be used in a lens".into());
                }
                Op::CLOSURE => {
                    return Err("it makes a function: functions it calls must be global".into());
                }
                Op::CONCAT => return Err("strings can't be used in a lens".into()),
                op => return Err(format!("it does something a lens can't ({op:?})")),
            }
        }
        Ok(false)
    }

    fn global(&mut self, name: &str) -> Res<V> {
        Ok(match name {
            "math" => V::Lib,
            "pi" => V::Lit(std::f64::consts::PI),
            "tau" => V::Lit(std::f64::consts::TAU),
            _ if self.p.vals.contains_key(name) => {
                self.uniform(Src::Global(name.into()), &format!("'{name}'"))?
            }
            _ if self.p.missing.iter().any(|m| m == name) => {
                return Err(format!("'{name}' is nil"));
            }
            _ => V::Fn(name.to_string()),
        })
    }

    fn arith(&mut self, op: &Op, a: V, b: V, out: &mut String) -> Res<V> {
        let sign = match op {
            Op::ADD => "+",
            Op::SUB => "-",
            Op::MULTIPLY => "*",
            Op::DIVIDE => "/",
            Op::MODULUS => "%",
            Op::POWER => "^",
            _ => "//",
        };
        if let (V::Lit(a), V::Lit(b)) = (&a, &b) {
            // the compiler would refuse some of these, 1 / 0 for one
            return Ok(V::Lit(match op {
                Op::ADD => a + b,
                Op::SUB => a - b,
                Op::MULTIPLY => a * b,
                Op::DIVIDE => a / b,
                Op::MODULUS => a - b * (a / b).floor(),
                Op::POWER => a.powf(*b),
                _ => (a / b).floor(),
            }));
        }
        let ((x, s), (y, t)) = (self.x(&a)?, self.x(&b)?);
        let ty = match (s, t) {
            (Ty::F, Ty::F) => Ty::F,
            (Ty::V(n), Ty::V(m)) if n == m => s,
            (Ty::V(_), Ty::F) => s,
            (Ty::F, Ty::V(_)) => t,
            _ => return Err(format!("'{sign}' between {} and {}", s.lua(), t.lua())),
        };
        let e = match op {
            Op::MODULUS => format!("{x} - {y} * floor({x} / {y})"),
            Op::FLOOR_DIVIDE => format!("floor({x} / {y})"),
            Op::POWER => match b {
                _ if ty != Ty::F => return Err("'^' wants numbers".into()),
                V::Lit(n) if n == 2. => format!("{x} * {x}"),
                V::Lit(n) if n == 3. => format!("{x} * {x} * {x}"),
                _ => format!("lua_pow({x}, {y})"),
            },
            _ => format!("{x} {sign} {y}"),
        };
        Ok(self.set(out, e, ty))
    }

    fn compare(&mut self, op: &Op, a: V, b: V, out: &mut String) -> Res<V> {
        let sign = match op {
            Op::EQUAL => "==",
            Op::NOT_EQUAL => "!=",
            Op::LESS => "<",
            Op::LESS_EQUAL => "<=",
            Op::GREATER => ">",
            _ => ">=",
        };
        let ((x, s), (y, t)) = (self.x(&a)?, self.x(&b)?);
        let same = matches!(op, Op::EQUAL | Op::NOT_EQUAL);
        let e = match (s, t) {
            (Ty::F, Ty::F) => format!("{x} {sign} {y}"),
            (Ty::B, Ty::B) if same => format!("{x} {sign} {y}"),
            (Ty::V(n), Ty::V(m)) if n == m && same => {
                let e = format!("all({x} == {y})");
                if sign == "==" { e } else { format!("!{e}") }
            }
            _ => return Err(format!("'{sign}' between {} and {}", s.lua(), t.lua())),
        };
        Ok(self.set(out, e, Ty::B))
    }

    /// `a and b`, `a or b`.
    fn either(&mut self, and: bool, a: V, b: V, out: &mut String) -> Res<V> {
        Ok(match (and, a, b) {
            (true, V::X(c, Ty::B), V::X(d, Ty::B)) => self.set(out, format!("{c} && {d}"), Ty::B),
            (false, V::X(c, Ty::B), V::X(d, Ty::B)) => self.set(out, format!("{c} || {d}"), Ty::B),
            (true, V::X(c, Ty::B) | V::When(c, ..), V::When(d, x, t)) => {
                let V::X(c, _) = self.set(out, format!("{c} && {d}"), Ty::B) else {
                    unreachable!()
                };
                V::When(c, x, t)
            }
            (true, V::X(c, Ty::B) | V::When(c, ..), b) => {
                let (x, t) = self.x(&b)?;
                V::When(c, x, t)
            }
            (false, V::When(c, x, s), V::When(d, y, t)) if s == t => {
                let e = self.set(out, format!("select({y}, {x}, {c})"), t);
                let c = self.set(out, format!("{c} || {d}"), Ty::B);
                V::When(self.x(&c)?.0, self.x(&e)?.0, t)
            }
            (false, V::When(c, x, s), b) => {
                let (y, t) = self.x(&b)?;
                if s != t {
                    return Err(format!("'and'/'or' picks between {} and {}", s.lua(), t.lua()));
                }
                self.set(out, format!("select({y}, {x}, {c})"), t)
            }
            (_, V::X(_, Ty::B), _) => {
                return Err("'or' picks between true/false and something else".into());
            }
            // a number or a vector is always true
            (true, V::Nil, _) => V::Nil,
            (false, V::Nil, b) => b,
            (true, _, b) => b,
            (false, a, _) => a,
        })
    }

    fn call(&mut self, n: u8, stack: &mut Vec<Slot>, out: &mut String) -> Res<Vec<V>> {
        let at = stack.len().checked_sub(n as usize + 1).ok_or("its bytecode makes no sense")?;
        let args: Vec<V> = stack.drain(at + 1..).map(|s| s.v).collect();
        let f = stack.pop().unwrap().v;
        match f {
            V::X(_, Ty::Pic) => {
                let at = match args.as_slice() {
                    [a] => match self.x(a)? {
                        (e, Ty::V(2)) => e,
                        (_, t) => return Err(format!("the picture is read at a vec2, not {}", t.lua())),
                    },
                    [x, y] => {
                        let (x, y) = (self.number(x, "the picture")?, self.number(y, "the picture")?);
                        format!("vec2<f32>({x}, {y})")
                    }
                    _ => return Err("the picture is read at one place: pic(p) or pic(x, y)".into()),
                };
                Ok(vec![self.set(out, format!("pic({at})"), Ty::V(3))])
            }
            V::Method(m) => self.method(&m, args, out),
            V::Fn(name) => match self.p.fns.get(&name) {
                Some(snip) => {
                    let (mut es, mut ts) = (vec![], vec![]);
                    for a in args.iter().take(snip.arity() as usize) {
                        let (e, t) = self.x(a)?;
                        if t != Ty::Pic {
                            es.push(e);
                        }
                        ts.push(t);
                    }
                    let (id, ret) = self.function(&name, snip, &ts)?;
                    Ok(vec![self.set(out, format!("{id}({})", es.join(", ")), ret)])
                }
                None => Ok(vec![self.builtin(&name, args, out)?]),
            },
            V::Nil => Err("it calls nil".into()),
            v => Err(format!("it calls {}", self.x(&v)?.1.lua())),
        }
    }

    fn builtin(&mut self, full: &str, args: Vec<V>, out: &mut String) -> Res<V> {
        let name = full.strip_prefix("math.").unwrap_or(full);
        let wants = |n: usize| {
            if args.len() == n {
                Ok(())
            } else {
                Err(format!("{full} takes {n}, not {}", args.len()))
            }
        };
        let is_math = full.len() != name.len();
        if let Some(f) = plain(name) {
            wants(1)?;
            let (e, t) = self.x(&args[0])?;
            if t == Ty::B {
                return Err(format!("{full} wants a number, not true or false"));
            }
            return Ok(self.set(out, format!("{f}({e})"), t));
        }
        let e = match name {
            "vec2" | "vec3" | "vec4" if !is_math => {
                let n = name.as_bytes()[3] - b'0';
                let mut es = vec![];
                for i in 0..n as usize {
                    es.push(match args.get(i) {
                        Some(a) => self.number(a, name)?,
                        None => "0.0f".into(),
                    });
                }
                let t = Ty::V(n);
                return Ok(self.set(out, format!("{}({})", t.wgsl(), es.join(", ")), t));
            }
            "min" | "max" if is_math => {
                let mut it = args.iter();
                let (mut e, t) = self.x(it.next().ok_or(format!("{full} of nothing"))?)?;
                for a in it {
                    let (b, s) = self.x(a)?;
                    if s != t || t == Ty::B {
                        return Err(format!("{full} between {} and {}", t.lua(), s.lua()));
                    }
                    e = format!("{name}({e}, {b})");
                }
                return Ok(self.set(out, e, t));
            }
            "now" => "u.time".into(),
            "rou" => {
                wants(1)?;
                format!("floor({} + 0.5)", self.number(&args[0], full)?)
            }
            "log" => match args.as_slice() {
                [a] => format!("log({})", self.number(a, full)?),
                [a, b] => format!("log({}) / log({})", self.number(a, full)?, self.number(b, full)?),
                _ => return Err(format!("{full} takes a number and maybe a base")),
            },
            "atan2" | "atan" => match args.as_slice() {
                [a] => format!("atan({})", self.number(a, full)?),
                [y, x] => format!("atan2({}, {})", self.number(y, full)?, self.number(x, full)?),
                _ => return Err(format!("{full} takes y and x")),
            },
            "pow" => {
                wants(2)?;
                return self.arith(&Op::POWER, args[0].clone(), args[1].clone(), out);
            }
            "fmod" => {
                wants(2)?;
                format!("{} % {}", self.number(&args[0], full)?, self.number(&args[1], full)?)
            }
            "rnd" | "random" => match args.as_slice() {
                [] => "rnd()".into(),
                [a] if !is_math => format!("rnd() * {}", self.number(a, full)?),
                [a, b] if !is_math => {
                    let (a, b) = (self.number(a, full)?, self.number(b, full)?);
                    format!("{a} + rnd() * ({b} - {a})")
                }
                _ => return Err("random numbers from a lens are 0 to 1: use rnd(a, b)".into()),
            },
            "pairs" | "ipairs" | "next" => {
                return Err("only 'for i = a, b' loops can be used in a lens".into());
            }
            _ => return Err(format!("'{full}' can't be called from a lens")),
        };
        Ok(self.set(out, e, Ty::F))
    }

    fn method(&mut self, name: &str, args: Vec<V>, out: &mut String) -> Res<Vec<V>> {
        let mut xs = vec![];
        for a in &args {
            xs.push(self.x(a)?);
        }
        let (v, Ty::V(n)) = xs[0].clone() else {
            return Err(format!("':{name}()' of {}", xs[0].1.lua()));
        };
        let t = Ty::V(n);
        let other = |i: usize, want: Ty| match xs.get(i) {
            Some((e, t)) if *t == want => Ok(e.clone()),
            Some((_, t)) => Err(format!("':{name}()' wants {}, not {}", want.lua(), t.lua())),
            None => Err(format!("':{name}()' wants {}", want.lua())),
        };
        let (e, ty) = match name {
            "length" => (format!("length({v})"), Ty::F),
            "length_squared" => (format!("dot({v}, {v})"), Ty::F),
            // of nothing it is nothing, not a division by zero
            "normalize" => (format!("{v} / max(length({v}), 1e-20)"), t),
            "dot" => (format!("dot({v}, {})", other(1, t)?), Ty::F),
            "distance" => (format!("distance({v}, {})", other(1, t)?), Ty::F),
            "cross" if n == 3 => (format!("cross({v}, {})", other(1, t)?), t),
            "reflect" if n < 4 => (format!("reflect({v}, {})", other(1, t)?), t),
            "lerp" => (format!("mix({v}, {}, {})", other(1, t)?, other(2, Ty::F)?), t),
            "unpack" => {
                return Ok("xyzw"
                    .chars()
                    .take(n as usize)
                    .map(|c| self.set(out, format!("{v}.{c}"), Ty::F))
                    .collect());
            }
            _ => return Err(format!("':{name}()' of {} can't be used in a lens", t.lua())),
        };
        Ok(vec![self.set(out, e, ty)])
    }

    /// `return ...`
    fn give(&mut self, w: &mut Walk, vals: Vec<V>, out: &mut String) -> Res<()> {
        let mut xs = vec![];
        for v in &vals {
            if matches!(v, V::Nil) {
                return Err("it has a way through that returns nothing".into());
            }
            xs.push(self.x(v)?);
        }
        let (e, t) = if w.name.is_empty() {
            // the lens gives a colour, however it's put
            let e = match xs.as_slice() {
                [(e, Ty::V(3))] => e.clone(),
                [(e, Ty::V(4))] => format!("{e}.xyz"),
                [(e, Ty::F)] => format!("vec3<f32>({e})"),
                [(r, Ty::F), (g, Ty::F), (b, Ty::F)] => format!("vec3<f32>({r}, {g}, {b})"),
                [(_, t)] => return Err(format!("it returns {}, not a colour", t.lua())),
                _ => return Err("it returns a colour: a vec3, a number for a grey, or r, g, b".into()),
            };
            (e, Ty::V(3))
        } else {
            match xs.as_slice() {
                [(_, Ty::Pic)] => return Err("it returns the picture itself".into()),
                [x] => x.clone(),
                _ => return Err("it returns more than one value: use a vector".into()),
            }
        };
        if w.ret.is_some_and(|r| r != t) {
            return Err(format!("it returns {} in one place and {} in another", w.ret.unwrap().lua(), t.lua()));
        }
        w.ret = Some(t);
        out.push_str(&format!("return {e};\n"));
        Ok(())
    }
}

fn constant_of(p: &SnippetProto, i: u16) -> Res<V> {
    match p.constants.get(i as usize) {
        Some(SnippetConst::Value(ExVal::Integer(n))) => Ok(V::Lit(*n as f64)),
        Some(SnippetConst::Value(ExVal::Number(n))) => Ok(V::Lit(*n)),
        Some(SnippetConst::Value(ExVal::Bool(b))) => Ok(V::X(b.to_string(), Ty::B)),
        Some(SnippetConst::Value(ExVal::String(s))) => Ok(V::Str(s.clone())),
        _ => Err("it has a constant a lens can't use".into()),
    }
}

fn name_of(p: &SnippetProto, i: u16) -> Res<String> {
    match constant_of(p, i)? {
        V::Str(s) => Ok(s),
        _ => Err("its bytecode makes no sense".into()),
    }
}

// --------------------------------------------------------------- the gpu's side

/// A lens on the gpu: the finished picture is drawn into `target`, and from
/// there through the function onto the window.
#[cfg(feature = "headed")]
pub struct Glass {
    wgsl: String,
    pub pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    buf: wgpu::Buffer,
    pub target: wgpu::TextureView,
    pub group: wgpu::BindGroup,
    size: (u32, u32),
}

#[cfg(feature = "headed")]
const UNIFORM_BYTES: u64 = 16 + 16 * MAX_VALS as u64;

/// The whole module, for a target of this format. A lens sees colours as
/// `'808080'` spells them, half way; an sRGB target reads and takes them in
/// light, where that is a fifth.
#[cfg(feature = "headed")]
fn module(wgsl: &str, format: wgpu::TextureFormat) -> String {
    format!("const SRGB = {};\n{wgsl}", format.is_srgb())
}

#[cfg(feature = "headed")]
impl Glass {
    /// The glass for `wgsl` at this size, keeping what it can of `old`.
    pub fn fit(
        old: Option<Glass>,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        size: (u32, u32),
        wgsl: &str,
    ) -> Result<Glass, String> {
        match old {
            Some(g) if g.wgsl == wgsl && g.size == size => Ok(g),
            Some(mut g) if g.wgsl == wgsl => {
                (g.target, g.group) = Self::target(device, &g.layout, &g.buf, format, size);
                g.size = size;
                Ok(g)
            }
            _ => Self::new(device, format, size, wgsl),
        }
    }

    fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        size: (u32, u32),
        wgsl: &str,
    ) -> Result<Glass, String> {
        // On the web the answer would only come later, and the translation is
        // the same one that is checked here.
        #[cfg(not(target_arch = "wasm32"))]
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("lens"),
            source: wgpu::ShaderSource::Wgsl(module(wgsl, format).into()),
        });
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty,
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lens"),
            entries: &[
                entry(
                    0,
                    wgpu::ShaderStages::FRAGMENT,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(
                    1,
                    wgpu::ShaderStages::FRAGMENT,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    2,
                    wgpu::ShaderStages::FRAGMENT,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
            ],
        });
        let pipeline = crate::post::pipeline(
            device,
            &shader,
            "lens",
            &[Some(&layout)],
            ("vs", "fs"),
            format,
        );
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lens"),
            size: UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(e) = pollster::block_on(scope.pop()) {
            return Err(e.to_string());
        }
        let (target, group) = Self::target(device, &layout, &buf, format, size);
        Ok(Glass {
            wgsl: wgsl.to_string(),
            pipeline,
            layout,
            buf,
            target,
            group,
            size,
        })
    }

    fn target(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        buf: &wgpu::Buffer,
        format: wgpu::TextureFormat,
        size: (u32, u32),
    ) -> (wgpu::TextureView, wgpu::BindGroup) {
        let view = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("lens"),
                size: wgpu::Extent3d {
                    width: size.0.max(1),
                    height: size.1.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());
        // clamped to the edge, and smooth between pixels
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lens"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        (view, group)
    }

    /// This frame's clock and numbers.
    pub fn load(&self, queue: &wgpu::Queue, time: f32, vals: &[[f32; 4]]) {
        let mut all = vec![[self.size.0 as f32, self.size.1 as f32, time, 0.]];
        all.extend(vals.iter().take(MAX_VALS));
        queue.write_buffer(&self.buf, 0, bytemuck::cast_slice(&all));
    }
}

/// The wgsl of a lens as naga sees it, for the tests.
#[cfg(test)]
mod tests {
    use super::*;
    use silt_lua::{lua::Lua, prelude::Compiler};

    /// Run `src`, which defines a global `f`, and translate it.
    fn lens(src: &str) -> Result<(Built, Vec<[f32; 4]>), String> {
        let mut lua = Lua::new_with_standard();
        let mut c = Compiler::new();
        lua.run(Some("t"), src, &mut c).map_err(|e| format!("{e:?}"))?;
        let mut got = Err("never ran".to_string());
        let _: Result<(), silt_lua::error::SiltError> = lua.enter(|vm, _| {
            let f = vm.globals.borrow().get_str("f").copied().unwrap();
            got = gather(vm, &f).and_then(|p| {
                let b = build(&p)?;
                let v = b.vals(&p).unwrap();
                Ok((b, v))
            });
            Ok(())
        });
        got
    }

    #[cfg(feature = "headed")]
    fn check(wgsl: &str) {
        use wgpu::naga;
        let wgsl = &module(wgsl, wgpu::TextureFormat::Rgba8UnormSrgb);
        let m = naga::front::wgsl::parse_str(wgsl)
            .unwrap_or_else(|e| panic!("{}\n{wgsl}", e.emit_to_string(wgsl)));
        naga::valid::Validator::new(Default::default(), naga::valid::Capabilities::empty())
            .validate(&m)
            .unwrap_or_else(|e| panic!("{e:?}\n{wgsl}"));
    }

    #[cfg(feature = "headed")]
    #[test]
    fn what_a_lens_can_say_is_good_wgsl() {
        for body in [
            "return pic(p)",
            "return 1",
            "return p.x, p.y, 0",
            "return vec4(p.x, 1, 0, 1)",
            "return pic(p.x, 1 - p.y) * 0.5 + vec3(0.1, 0, 0)",
            "local a, b = 1, 2.5 a, b = b, a a += p.x return a - b",
            "local c = 1 if p.x > 0.5 and p.y < 2 then c = 2 elseif p.x < 0.1 then c = 3 else local d = 5 c = d end return c",
            "local s = 0 for i = 1, 4 do local k = i * 2 if k > 3 then break end s = s + k end return s",
            "local s = 0 for x = -2, 2 do for y = 2, -2, -1 do s = s + pic(p + vec2(x, y) / size).x end end return s / 25",
            "local s = 0 while s < 5 do s = s + 1 if s == 3 then break end end return s",
            "local s = 0 while true do if s > 3 then break else s = s + 1 end end return s",
            "if p.x > 1 then return pic(p) end local h = p.x > 0 and 1 or 2 return math.sin(h) * 2",
            "if p.x > 1 and p.y > 1 or p.x < 0 then return 1 else return 0 end",
            "local x, y = p:unpack() return math.max(math.sin(x), math.abs(y), 0.5)",
            "local v = vec3(1, 2, 3) return pic(p):dot(v:normalize()) * v:length()",
            "local c = pic(p) return c:lerp(vec3(1, 1, 1) * c:dot(vec3(.3, .6, .1)), 0.5)",
            "local on = not (p.x == p.y or p.x ~= 2) return on and p.x or p.y",
            "return p.x < .3 and 0 or p.x < .6 and .5 or 1",
            "return (p.x % 0.1) * 10 // 1 + p.y ^ 2 + p.y ^ -1.5 + 7 % 3 + 2 ^ 8",
            "local step = p.x - 0.5 local s = 0 for i = 0, 1, step do s = s + i end return s",
            "p = p * 2 return pic(p)",
            "return math.min(pic(p), vec3(.5, .5, .5))",
            "return p.x > .5 and pic(p) or pic(p) * .2",
            "return math.pi / math.fmod(p.x, 2) + math.atan(p.y, p.x) + math.random()",
        ] {
            let src = format!("function f(p, pic, size) {body} end");
            match lens(&src) {
                Ok((b, _)) => check(&b.wgsl),
                Err(e) => panic!("{body}\n{e}"),
            }
        }
    }

    #[cfg(feature = "headed")]
    #[test]
    fn it_calls_the_carts_functions_and_reads_its_numbers() {
        let (b, v) = lens(
            "amt = 3 on = true tint = vec3(1, 2, 3)
             local depth = 0.5
             function wave(x, k) return math.sin(x * k) * amt end
             function blur(q, get) return (get(q) + get(q + vec2(depth, 0))) / 2 end
             function f(p, pic)
                 local c = blur(p, pic) * tint
                 if on then c = c * wave(p.x, 2) + c * wave(1, 2) end
                 return c
             end",
        )
        .unwrap();
        check(&b.wgsl);
        assert_eq!(v.len(), 4);
        for want in [[3., 0., 0., 0.], [1., 0., 0., 0.], [1., 2., 3., 0.], [0.5, 0., 0., 0.]] {
            assert!(v.contains(&want), "{want:?} in {v:?}");
        }
        // `wave` is used with one set of types, so it's there once
        assert_eq!(b.wgsl.matches("_wave(").count(), 3);
    }

    /// Draw through `b` onto an 8x8 target of floats, and read it back.
    #[cfg(feature = "headed")]
    fn drawn(device: &wgpu::Device, queue: &wgpu::Queue, b: &Built, v: &[[f32; 4]]) -> Vec<[f32; 3]> {
        let format = wgpu::TextureFormat::Rgba16Float;
        let g = Glass::fit(None, device, format, (8, 8), &b.wgsl).unwrap();
        g.load(queue, 1.5, v);
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: 8, height: 8, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256 * 8,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    depth_slice: None,
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&g.pipeline);
            pass.set_bind_group(0, &g.group, &[]);
            pass.draw(0..4, 0..1);
        }
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: None,
                },
            },
            tex.size(),
        );
        queue.submit([enc.finish()]);
        buf.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = buf.slice(..).get_mapped_range().unwrap().to_vec();
        let at = |x: usize, y: usize, c: usize| {
            let i = y * 256 + x * 8 + c * 2;
            // a half float
            let h = u16::from_le_bytes([bytes[i], bytes[i + 1]]);
            let (exp, frac) = ((h >> 10) as i32 & 31, (h & 1023) as f32 / 1024.);
            let n = if exp == 0 { frac * 2f32.powi(-14) } else { (1. + frac) * 2f32.powi(exp - 15) };
            if h >> 15 == 1 { -n } else { n }
        };
        (0..64).map(|i| [0, 1, 2].map(|c| at(i % 8, i / 8, c))).collect()
    }

    /// The same functions in Lua and on the gpu, at every pixel of a small
    /// target: a translation can be good WGSL and still say something else.
    #[cfg(feature = "headed")]
    #[test]
    fn the_gpu_says_what_lua_says() {
        let instance = wgpu::Instance::default();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            eprintln!("no GPU adapter: skipping");
            return;
        };
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        for body in [
            "return p.x, p.y, p.x * p.y",
            "local a, b = p.x, p.y a, b = b, a if a > b then a, b = b, a + 1 end return a, b, a - b",
            "local c = 1 if p.x > 0.5 and p.y < .4 then c = 2 elseif p.x < 0.2 or p.y > .8 then c = 3 else local d = 5 c = d end return c",
            "local s = 0 for i = 1, 9 do local k = i * p.x if k > 3 then break end s = s + k end return s",
            "local s = 0 for i = 1, 3 do for j = i, 1, -1 do if j == 2 then s = s + p.y else s = s * 2 + 1 end end end return s",
            "local s, n = p.x, 0 while s < 5 do s = s * 1.5 + .1 n = n + 1 if n == 6 then break end end return s, n, 0",
            "local n = 0 while true do if n > p.x * 8 then break else n = n + 1 end end return n",
            "for i = 0, 1, .125 do if i > p.x then return i end end return 7",
            "return (p.x - .5) % .3, (p.y - .5) // .2, (p.x - .5) ^ 3",
            "return (p.x - .5) ^ 2, p.y ^ 2.5, -p.x ^ 2",
            "return p.x > .3 and p.y or p.x > .1 and 2 or 3",
            "local on = p.x > .5 or not (p.y > .5) if not on then return 0 end return on and 1 or 2",
            "local v = vec3(p.x, p.y, 1) return v:dot(vec3(1, 2, 3)), v:length(), v:normalize().x",
            "local v = vec2(p.x, 1):lerp(p, .25) local x, y = v:unpack() return x, y, v:distance(p)",
            "local v = p * 2 - vec2(1, 1) return v.x, (-v).y, v == p and 1 or 0",
            "return math.max(p.x, p.y, .4), math.min(p.x, .3), math.floor(p.x * 5)",
            "return math.sin(p.x * 9), math.cos(p.y * 9), math.abs(p.x - .5) / math.sqrt(p.y)",
            "return tri(p.x * 3) * amt, tri(p.y * 2), on and tint.y or 0",
            "local q = p q = q * 2 local r = q q = q + p return q.x, r.x, r.y",
            "local a = p.x local b = a a = a + 1 for i = 1, 2 do b = a a = a * 2 end return a, b, 0",
        ] {
            let src = format!(
                "amt = 0.75 on = true tint = vec3(0, 2.5, 0)
                 function tri(x) local f = x % 1 if f < .5 then return f * 2 end return 2 - f * 2 end
                 function f(p, pic, size) {body} end"
            );
            let (b, v) = lens(&src).unwrap_or_else(|e| panic!("{body}\n{e}"));
            let got = drawn(&device, &queue, &b, &v);
            let mut lua = Lua::new_with_standard();
            let mut c = Compiler::new();
            lua.run(Some("t"), &src, &mut c).unwrap();
            for (i, got) in got.iter().enumerate() {
                let (x, y) = ((i % 8) as f64 / 8. + 0.0625, (i / 8) as f64 / 8. + 0.0625);
                let ask = format!(
                    "local a, b, c = f(vec2({x}, {y}), nil, vec2(8, 8)) if b == nil then b, c = a, a end return vec3(a, b, c)"
                );
                let want = match lua.run(None, &ask, &mut c) {
                    Ok(ExVal::Vec3(v)) => v.0.to_array(),
                    other => panic!("{body}: {other:?}"),
                };
                for k in 0..3 {
                    let off = (got[k] - want[k]).abs();
                    assert!(off < 0.004 * want[k].abs().max(1.), "{body}\nat {x}, {y}: gpu {got:?}, lua {want:?}\n{}", b.wgsl);
                }
            }
        }
    }

    #[test]
    fn what_it_cant_is_said_plainly() {
        for (src, want) in [
            ("function f(p) return {1} end", "tables"),
            ("function f(p) return 'a' end", "strings"),
            ("function f(p) z = 1 return 1 end", "sets a global"),
            ("function f(p) return zip end", "'zip' is nil"),
            ("function f(p) return g(p) end function g(q) return f(q) end", "calls itself"),
            ("function g(x) return x.q end function f(p) return g(p) end", "in 'g': 'q' is not a field of vec2"),
            ("function f(p) if p.x > 1 then return 1 end end", "returns nothing"),
            ("function f(p) local c if p.x > 1 then c = 1 end return c end", "starting value"),
            ("local t = {f = f} function f(p) return t end", "table"),
            ("function f(p) return p + vec3(1, 2, 3) end", "between a vec2 and a vec3"),
            ("function f(p) repeat local a = 1 until p.x > 1 return 1 end", "repeat"),
            ("function f(p) for k, v in pairs(p) do end return 1 end", "for i = a, b"),
            ("function f(p) print(p) return 1 end", "'print' can't be called"),
            ("function f(p) p.x = 1 return 1 end", "make a new vector"),
            ("function f(p) return p.x > 1 and 1 end", "'or y'"),
        ] {
            match lens(src) {
                Ok((b, _)) => panic!("{src} was taken:\n{}", b.wgsl),
                Err(e) => assert!(e.contains(want), "{src}\n said: {e}\n want: {want}"),
            }
        }
    }
}
