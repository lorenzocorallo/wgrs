//! Calls to `wgrsd`. They run on the background executor and come back as tasks.

use crate::format;
use futures::{
    StreamExt as _,
    future::{Either, select},
    lock::Mutex,
    stream::BoxStream,
};
use gpui_kit::{App, AppContext as _, Task};
use std::{pin::pin, sync::Arc, time::Duration};
use wgrs_common::dbus::{Error, ManagerProxy};
use zbus::fdo;

/// Longest wait for calls that only read. Starting the service takes well under a second; calls
/// that connect or ask for a password have no limit here, because the daemon and the user decide.
pub const READ_TIMEOUT: Duration = Duration::from_secs(20);

/// Why a call failed, as far as the window reacts differently.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    NotInstalled,
    Unreachable(String),
    /// Also when the user dismissed the password prompt. With the reason, as a sentence without its end.
    NotAuthorized(String),
    Exists,
    Conflict,
    Other(String),
}

impl Failure {
    pub fn message(&self) -> String {
        match self {
            Self::NotInstalled => "The wgrs service is not installed.".into(),
            Self::Unreachable(_) => "The wgrs service does not answer.".into(),
            Self::NotAuthorized(reason) => format!("{reason}. Nothing was changed."),
            Self::Exists => "This name is already in use.".into(),
            Self::Conflict => "The tunnel was changed by another program.".into(),
            Self::Other(message) => message.clone(),
        }
    }

    /// What it means for the user if the tunnels cannot be listed, and what to do about it.
    pub fn explain_no_list(&self) -> (&'static str, String) {
        match self {
            Self::NotInstalled => (
                "The wgrs service is not installed",
                "wgrs needs its system service, wgrsd, to manage tunnels. Install the wgrs package again, \
                 then retry."
                    .into(),
            ),
            Self::NotAuthorized(_) => (
                "You are not allowed to see the tunnels",
                "Ask an administrator for access, or use wgrs from a local session.".into(),
            ),
            Self::Unreachable(detail) => (
                "The wgrs service does not answer",
                format!("Check it with “systemctl status wgrsd”, then retry. ({detail})"),
            ),
            other => ("Could not list the tunnels", other.message()),
        }
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        match error {
            Error::ZBus(error) => error.into(),
            Error::NotAuthorized(reason) => Self::NotAuthorized(format::sentence(&reason)),
            Error::Exists(_) => Self::Exists,
            Error::Conflict(_) => Self::Conflict,
            Error::InvalidName(m) | Error::InvalidConfig(m) | Error::NotFound(m) | Error::Failed(m) => {
                Self::Other(format::sentence(&m))
            }
        }
    }
}

impl From<zbus::Error> for Failure {
    fn from(error: zbus::Error) -> Self {
        match fdo::Error::from(error) {
            fdo::Error::ServiceUnknown(_) | fdo::Error::NameHasNoOwner(_) => Self::NotInstalled,
            fdo::Error::AccessDenied(_)
            | fdo::Error::AuthFailed(_)
            | fdo::Error::InteractiveAuthorizationRequired(_) => Self::NotAuthorized("Access denied".into()),
            // The service refused the call without looking at it.
            fdo::Error::LimitsExceeded(message) => Self::Other(format::sentence(&message)),
            other => Self::Unreachable(other.to_string()),
        }
    }
}

/// Waits for `call`, but not longer than `timeout`.
pub async fn within<T>(
    timeout: Task<()>,
    call: impl Future<Output = Result<T, Failure>>,
) -> Result<T, Failure> {
    match select(pin!(call), timeout).await {
        Either::Left((result, _)) => result,
        Either::Right(_) => Err(Failure::Unreachable("timed out".into())),
    }
}

/// A connection that is made on first use, and made again after it broke.
#[derive(Clone, Default)]
pub struct Backend(Arc<Mutex<Option<ManagerProxy<'static>>>>);

impl Backend {
    /// For what the user asked for.
    pub fn call<T, F>(
        &self,
        cx: &App,
        method: impl FnOnce(ManagerProxy<'static>) -> F + Send + 'static,
    ) -> Task<Result<T, Failure>>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, Error>> + Send,
    {
        let this = self.clone();
        cx.background_spawn(async move { this.run(method).await })
    }

    /// For background reads.
    pub fn read<T, F>(
        &self,
        cx: &App,
        method: impl FnOnce(ManagerProxy<'static>) -> F + Send + 'static,
    ) -> Task<Result<T, Failure>>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, Error>> + Send,
    {
        let this = self.clone();
        let timeout = cx.background_executor().timer(READ_TIMEOUT);
        cx.background_spawn(async move { within(timeout, this.run(method)).await })
    }

    /// Yields whenever the stored tunnels changed.
    pub fn changes(&self, cx: &App) -> Task<Result<BoxStream<'static, ()>, Failure>> {
        self.call(cx, async |manager| {
            let signals = manager.receive_tunnels_changed().await.map_err(Error::from)?;
            Ok(signals.map(drop).boxed())
        })
    }

    async fn run<T, F>(&self, method: impl FnOnce(ManagerProxy<'static>) -> F) -> Result<T, Failure>
    where
        F: Future<Output = Result<T, Error>>,
    {
        let result = match self.manager().await {
            Ok(manager) => method(manager).await.map_err(Failure::from),
            Err(error) => Err(error.into()),
        };
        if matches!(result, Err(Failure::Unreachable(_))) {
            *self.0.lock().await = None;
        }
        result
    }

    async fn manager(&self) -> zbus::Result<ManagerProxy<'static>> {
        let mut slot = self.0.lock().await;
        if let Some(manager) = &*slot {
            return Ok(manager.clone());
        }
        let manager = ManagerProxy::new(&zbus::Connection::system().await?).await?;
        Ok(slot.insert(manager).clone())
    }
}
