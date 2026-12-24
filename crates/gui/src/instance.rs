//! One window per session: whoever starts first owns a name on the session bus, and later starts hand
//! over what they were asked to do.

use crate::cli::Request;
use futures::channel::{mpsc, oneshot};
use std::{
    ffi::OsString,
    os::unix::ffi::{OsStrExt as _, OsStringExt as _},
    time::Duration,
};
use wgrs_common::APP_ID;
use zbus::{
    connection,
    fdo::{self, RequestNameFlags},
};

const INTERFACE: &str = "io.github.lorenzocorallo.wgrs.Window";
const PATH: &str = "/io/github/lorenzocorallo/wgrs/Window";
/// A window that takes longer to answer hangs.
const PATIENCE: Duration = Duration::from_secs(5);

/// A request from a later start.
pub struct Incoming {
    pub request: Request,
    /// To be answered by the window, so that nothing gets lost in a process that is about to end.
    pub accepted: oneshot::Sender<()>,
}

struct Window(mpsc::UnboundedSender<Incoming>);

#[zbus::interface(name = "io.github.lorenzocorallo.wgrs.Window")]
impl Window {
    /// Paths are bytes, because they need not be UTF-8. An empty token stands for none.
    async fn open(&self, import: bool, files: Vec<Vec<u8>>, activation_token: String) -> fdo::Result<()> {
        let request = Request {
            import,
            files: files.into_iter().map(|path| OsString::from_vec(path).into()).collect(),
            activation_token: Some(activation_token).filter(|token| !token.is_empty()),
        };
        let (accepted, answer) = oneshot::channel();
        let gone = || fdo::Error::Failed("the window is closing".into());
        self.0.unbounded_send(Incoming { request, accepted }).map_err(|_| gone())?;
        answer.await.map_err(|_| gone())
    }
}

/// This process shows the window. The name is given up together with `_connection`.
pub struct Primary {
    pub requests: mpsc::UnboundedReceiver<Incoming>,
    pub _connection: Option<zbus::Connection>,
}

/// Returns `None` if another process took over the request.
pub async fn claim(request: &Request) -> Result<Option<Primary>, String> {
    let (sender, requests) = mpsc::unbounded();
    let connecting = async {
        connection::Builder::session()?.serve_at(PATH, Window(sender))?.method_timeout(PATIENCE).build().await
    };
    let connection = match connecting.await {
        Ok(connection) => connection,
        // Without a session bus there is nobody to hand over to.
        Err(_) => return Ok(Some(Primary { requests, _connection: None })),
    };
    let files: Vec<_> = request.files.iter().map(|path| path.as_os_str().as_bytes()).collect();
    let token = request.activation_token.as_deref().unwrap_or_default();
    // The other process can end between the two calls, and then it is our turn.
    for _ in 0..3 {
        // By default zbus lets others take the name away.
        match connection.request_name_with_flags(APP_ID, RequestNameFlags::DoNotQueue.into()).await {
            Err(zbus::Error::NameTaken) => {}
            Ok(_) => return Ok(Some(Primary { requests, _connection: Some(connection) })),
            Err(error) => return Err(format!("cannot use the session bus: {error}")),
        }
        let open = (request.import, &files, token);
        if connection.call_method(Some(APP_ID), PATH, Some(INTERFACE), "Open", &open).await.is_ok() {
            return Ok(None);
        }
    }
    Err("the window that is open does not answer, so end that process first".into())
}
