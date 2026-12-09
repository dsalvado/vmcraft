use std::{convert::Infallible, error, fmt, io};

#[cfg(feature = "usbredir")]
use usbredirhost::rusb;

#[cfg(feature = "qmp")]
use qapi::ExecuteError;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Zbus(zbus::Error),
    #[cfg(feature = "usbredir")]
    Rusb(rusb::Error),
    #[cfg(feature = "usbredir")]
    Usbredir(usbredirhost::Error),
    Failed(String),
    #[cfg(feature = "qmp")]
    Qmp(ExecuteError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "IO error: {e}"),
            Error::Zbus(e) => write!(f, "zbus error: {e}"),
            #[cfg(feature = "usbredir")]
            Error::Rusb(e) => write!(f, "rusb error: {e}"),
            #[cfg(feature = "usbredir")]
            Error::Usbredir(e) => write!(f, "usbredir error: {e}"),
            Error::Failed(e) => write!(f, "{e}"),
            #[cfg(feature = "qmp")]
            Error::Qmp(e) => write!(f, "qmp error: {}", e),
        }
    }
}

impl error::Error for Error {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            Error::Zbus(e) => Some(e),
            #[cfg(feature = "usbredir")]
            Error::Rusb(e) => Some(e),
            #[cfg(feature = "usbredir")]
            Error::Usbredir(e) => Some(e),
            Error::Failed(_) => None,
            #[cfg(feature = "qmp")]
            Error::Qmp(e) => Some(e),
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<zbus::Error> for Error {
    fn from(e: zbus::Error) -> Self {
        Error::Zbus(e)
    }
}

impl From<zbus::fdo::Error> for Error {
    fn from(e: zbus::fdo::Error) -> Self {
        Error::Zbus(e.into())
    }
}

impl From<zbus::zvariant::Error> for Error {
    fn from(e: zbus::zvariant::Error) -> Self {
        Error::Zbus(e.into())
    }
}

impl From<zbus::names::Error> for Error {
    fn from(e: zbus::names::Error) -> Self {
        Error::Zbus(e.into())
    }
}

#[cfg(feature = "usbredir")]
impl From<rusb::Error> for Error {
    fn from(e: rusb::Error) -> Self {
        Error::Rusb(e)
    }
}

#[cfg(feature = "usbredir")]
impl From<usbredirhost::Error> for Error {
    fn from(e: usbredirhost::Error) -> Self {
        Error::Usbredir(e)
    }
}

#[cfg(feature = "qmp")]
impl From<ExecuteError> for Error {
    fn from(e: ExecuteError) -> Self {
        Error::Qmp(e)
    }
}

impl From<Infallible> for Error {
    fn from(_: Infallible) -> Self {
        unreachable!()
    }
}

pub type Result<T> = std::result::Result<T, Error>;
