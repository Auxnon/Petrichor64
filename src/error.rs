use std::{
    fmt::{Display, Formatter},
    sync::mpsc::SendError,
};

use silt_lua::error::{ErrorOut, ErrorTuple};

// use piccolo::{PrototypeError, StaticError};

pub enum P64Error {
    PermPathTraversal,
    IoError(std::io::Error),
    IoUtf8Error,
    IoInvalidArchive(&'static str),
    IoFileNotFound(Box<str>),
    IoNotFileOrDir(Box<str>),
    IoEmptyFile,
    LuaParseError(std::io::Error),
    LuaCompileError(std::io::Error),
    /// The error tuples plus the source index they came from (as reported by
    /// silt's ErrorOut). The index lets the host resolve the originating source
    /// text for a snippet — see `scripts` in lua_define.
    LuaRunError(Vec<ErrorTuple>, usize),
    /// currently a convenience for handling failed lua instance caught from loop
    LuaLoopFail,
    /// Lua isntance is destroyed and thus it's channel is closed
    LuaClosed,
    LuaGenericError,
    MissingAssets,
    MissingScripts,
    /// Every bundle slot is occupied. Ids are u8 and one live bundle means one live
    /// Lua thread, so this is unreachable in practice — but it beats handing out an
    /// id that is already in use.
    BundleSlotsFull,
    ChannelTimeoutError(u8),
    ChannelDisconnectedError,
    /// The instance's `Policy` doesn't allow this (`host.rs`).
    PolicyDenied(&'static str),
}

impl Display for P64Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        match self {
            P64Error::PermPathTraversal => write!(f, "Permission denied: Path traversal"),
            P64Error::IoError(err) => write!(f, "IO Error: {}", err),
            P64Error::IoUtf8Error => write!(f, "IO Error: UTF-8 conversion"),
            P64Error::IoInvalidArchive(err) => write!(f, "IO Error: Invalid archive {}", err),
            P64Error::IoFileNotFound(fi) => write!(f, "IO Error: File {} not found", fi),
            P64Error::IoNotFileOrDir(fi) => {
                write!(f, "IO Error: {} is not a File or directory", fi)
            }
            P64Error::IoEmptyFile => write!(f, "IO Error: Empty file"),
            P64Error::LuaParseError(err) => write!(f, "Lua Error: {}", err),
            P64Error::LuaCompileError(err) => write!(f, "Lua Error: {}", err),
            P64Error::LuaLoopFail => write!(f, "Lua loop closed"),
            P64Error::LuaClosed => write!(f, "Lua instance currently purged"),
            P64Error::MissingAssets => write!(f, "Missing app asset directory and contents"),
            P64Error::MissingScripts => write!(f, "Missing app script directory and contents"),
            P64Error::ChannelTimeoutError(i) => {
                let op = match i {
                    0 => "load",
                    1 => "func",
                    2 => "die",
                    _ => "?",
                };
                write!(
                    f,
                    "Lua thread alive but did not reply to '{op}' in time (stuck mid-call)"
                )
            }
            P64Error::BundleSlotsFull => write!(f, "No free bundle slot (256 in use)"),
            P64Error::ChannelDisconnectedError => write!(f, "Lua thread channel broken"),
            P64Error::PolicyDenied(what) => write!(f, "Not allowed for this cart: {}", what),
            P64Error::LuaGenericError => write!(f, "Lua unknown failure occured"),
            P64Error::LuaRunError(err, _) => {
                let s = err
                    .iter()
                    .map(|e| e.to_string())
                    .collect::<Vec<_>>()
                    .join("; ");
                write!(f, "{}", s)
            }
        }
    }
}

impl From<std::str::Utf8Error> for P64Error {
    fn from(_value: std::str::Utf8Error) -> Self {
        P64Error::IoUtf8Error
    }
}

impl<T> From<SendError<T>> for P64Error {
    fn from(_: SendError<T>) -> Self {
        P64Error::ChannelDisconnectedError
    }
}

impl From<Vec<ErrorTuple>> for P64Error {
    fn from(value: Vec<ErrorTuple>) -> Self {
        // No source index available on a bare tuple vec.
        P64Error::LuaRunError(value, usize::MAX)
    }
}

impl From<ErrorOut> for P64Error {
    fn from(value: ErrorOut) -> Self {
        P64Error::LuaRunError(value.errors, value.source_index)
    }
}

impl std::fmt::Debug for P64Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self)
    }
}

impl std::error::Error for P64Error {}

// impl From<ParserError> for P64Error {
//     fn from(value: ParserError) -> Self {
//         P64Error::IoError(std::io::Error::new(std::io::ErrorKind::Other, value))
//     }
// }

// impl From<CompilerError> for P64Error {
//     fn from(value: CompilerError) -> Self {
//         P64Error::IoError(std::io::Error::new(std::io::ErrorKind::Other, value))
//     }
// }

// impl From<StaticError> for P64Error {
//     fn from(value: LuaError ) -> Self {
//         P64Error::IoError(std::io::Error::new(std::io::ErrorKind::Other, value))
//     }
// }

// impl From<PrototypeError> for P64Error {
//     fn from(value: LuaError) -> Self {
//         match value {
//             LuaError::VmCompileError
//             LuaError::VmCompileError
//             PrototypeError::Parser(e) => {
//                 P64Error::LuaParseError(std::io::Error::new(std::io::ErrorKind::Other, e))
//             }
//             PrototypeError::Compiler(e) => {
//                 P64Error::LuaCompileError(std::io::Error::new(std::io::ErrorKind::Other, e))
//             }
//         }
//     }
// }
