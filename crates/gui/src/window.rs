//! The window around the root view: opens it, and brings it to the user when wgrs is started again.

use crate::{
    cli::Request,
    drivers,
    frame::{self, Frame},
    instance::{Incoming, Primary},
    preferences::Preferences,
    shell::Shell,
};
use futures::StreamExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Bounds, Entity, GraphicalEnvironment, Point, QuitMode,
    Size, Task, Window, WindowBounds, WindowDecorations, WindowOptions, WindowingRequest, px, size,
};
use std::process;
use wgrs_common::{APP_ID, settings::Settings};

pub fn run(request: Request, settings: Settings, primary: Primary, cx: &mut App) {
    let opening = open(None, cx, move |window, cx| {
        let preferences = cx.new(|cx| Preferences::new(settings, cx));
        cx.new(|cx| Shell::new(preferences, request, window, cx))
    });
    cx.spawn(async move |cx| {
        // Taking only the field that is used would drop the connection, and the name with it.
        let Primary { mut requests, _connection } = primary;
        let (mut window, shell) = match opening.await {
            Ok((window, frame)) => (window, frame.read_with(cx, |frame, _| frame.shell().clone())),
            Err(error) => {
                drivers::all();
                fail(error)
            }
        };
        while let Some(Incoming { request, accepted }) = requests.next().await {
            // An error means that the window was closed and the process is about to end. Then nobody
            // accepts the request, and whoever sent it opens a window of its own.
            let Ok(active) = window.update(cx, |_, window, _| window.is_window_active()) else { break };
            let _ = accepted.send(());
            if !active {
                window = match bring(window, &shell, request.activation_token.clone(), cx).await {
                    Ok(window) => window,
                    Err(error) => fail(error),
                };
            }
            let _ = window.update(cx, |_, window, cx| {
                shell.update(cx, |shell, cx| shell.accept(request, window, cx));
            });
        }
    })
    .detach();
}

fn fail(error: anyhow::Error) -> ! {
    eprintln!("wgrs: could not open a window: {error}");
    process::exit(1);
}

fn open(
    bounds: Option<WindowBounds>,
    cx: &mut App,
    shell: impl FnOnce(&mut Window, &mut App) -> Entity<Shell> + 'static,
) -> Task<anyhow::Result<(AnyWindowHandle, Entity<Frame>)>> {
    // The compositor decides about the place, and in a tiling layout about the size, too.
    let content = size(px(960.), px(640.));
    let is_first = bounds.is_none();
    let bounds = bounds.unwrap_or(WindowBounds::Windowed(Bounds::new(Point::default(), content)));
    let options = WindowOptions {
        titlebar: None,
        app_id: Some(APP_ID.into()),
        window_bounds: Some(bounds),
        window_decorations: Some(WindowDecorations::Server),
        window_min_size: Some(size(px(320.), px(280.))),
        ..Default::default()
    };
    gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title("wgrs");
        if is_first {
            // Only now it is known whether the compositor draws the frame.
            let extent = frame::extent(window);
            if extent != Size::default() {
                window.resize(content + extent);
            }
        }
        let shell = shell(window, cx);
        cx.new(|_| Frame::new(shell))
    })
}

/// Moves everything into a new window. A Wayland client cannot raise a window or bring it to another
/// workspace, but every compositor shows a new one where the user is.
async fn bring(
    old: AnyWindowHandle,
    shell: &Entity<Shell>,
    activation_token: Option<String>,
    cx: &mut AsyncApp,
) -> anyhow::Result<AnyWindowHandle> {
    let (bounds, is_busy) = old.update(cx, |_, window, cx| {
        shell.update(cx, |shell, cx| shell.remember_focus(window, cx));
        (window.window_bounds(), shell.read(cx).is_busy(cx))
    })?;
    // The toolkit only uses a token when it connects, which it does not do with open windows. An answer
    // that comes while there is no window would be lost.
    let has_token = activation_token.is_some() && !is_busy;
    if has_token {
        cx.update(|cx| cx.set_quit_mode(QuitMode::Explicit));
        old.update(cx, |_, window, _| window.remove_window())?;
        cx.update(|cx| cx.request_windowing(WindowingRequest::Headless)).await?;
        let environment = GraphicalEnvironment { activation_token, ..GraphicalEnvironment::detect() };
        cx.update(|cx| cx.request_windowing(WindowingRequest::Windowed(environment))).await?;
    }
    let shell = shell.clone();
    let opening = cx.update(|cx| {
        open(Some(bounds), cx, move |window, cx| {
            // Not after the new one is drawn: answers go to the window that drew their receiver last, and
            // if that is one that was closed, they are lost, too.
            let _ = old.update(cx, |_, window, _| window.remove_window());
            shell.update(cx, |shell, cx| shell.moved(window, cx));
            shell
        })
    });
    let (new, _) = opening.await?;
    if has_token {
        cx.update(|cx| cx.set_quit_mode(QuitMode::Default));
    }
    Ok(new)
}
