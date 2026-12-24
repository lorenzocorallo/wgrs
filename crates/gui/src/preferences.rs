//! The user's settings while the window is open.

use crate::{format, state::Notice, tray};
use gpui_kit::{AppContext as _, Context, EventEmitter};
use std::{io, sync::Arc};
use wgrs_common::settings::Settings;

type Change = Arc<dyn Fn(&mut Settings) + Send + Sync>;

pub struct Preferences {
    settings: Settings,
    /// Made here and not yet stored.
    changes: Vec<Change>,
}

impl EventEmitter<Notice> for Preferences {}

impl Preferences {
    pub fn new(settings: Settings, cx: &mut Context<Self>) -> Self {
        // The process does not wait for work in the background, but it does wait a moment for this.
        // Changes that are being stored right now are stored twice, which does no harm.
        cx.on_app_quit(|this, cx| {
            let changes = this.changes.clone();
            cx.background_spawn(async move {
                if !changes.is_empty()
                    && let Ok(settings) = store(&changes)
                {
                    let _ = tray::update(settings.wants_tray()).await;
                }
            })
        })
        .detach();
        Self { settings, changes: Vec::new() }
    }

    pub fn get(&self) -> &Settings {
        &self.settings
    }

    pub fn is_storing(&self) -> bool {
        !self.changes.is_empty()
    }

    /// Applies a change here and now, and stores it in the background.
    pub fn change(&mut self, change: impl Fn(&mut Settings) + Send + Sync + 'static, cx: &mut Context<Self>) {
        let before = self.settings.clone();
        change(&mut self.settings);
        if self.settings == before {
            return;
        }
        cx.notify();
        let is_storing = self.is_storing();
        self.changes.push(Arc::new(change));
        if !is_storing {
            self.store(cx);
        }
    }

    fn store(&self, cx: &mut Context<Self>) {
        let changes = self.changes.clone();
        let count = changes.len();
        let storing = cx.background_spawn(async move { store(&changes) });
        cx.spawn(async move |this, cx| {
            let result = storing.await;
            let _ = this.update(cx, |this, cx| {
                this.changes.drain(..count);
                // One after the other, so that the last change is also the last one stored.
                if this.is_storing() {
                    this.store(cx);
                }
                match result {
                    Ok(_) if this.is_storing() => {}
                    Ok(settings) => {
                        this.settings = settings;
                        cx.notify();
                        this.update_tray(cx);
                    }
                    Err(error) => cx.emit(Notice {
                        title: "Could not save the settings".into(),
                        text: format::sentence(&error.to_string()).into(),
                        about: Vec::new(),
                        quiet: false,
                    }),
                }
            });
        })
        .detach();
    }

    /// Shows tunnels in the list, for example because the user just stored them.
    pub fn show(&mut self, names: Vec<String>, cx: &mut Context<Self>) {
        self.change(move |settings| settings.hidden.retain(|hidden| !names.contains(hidden)), cx);
    }

    pub fn hide(&mut self, name: String, cx: &mut Context<Self>) {
        self.change(move |settings| settings.hidden.extend([name.clone()]), cx);
    }

    /// Makes the tray agent follow the stored settings.
    pub fn update_tray(&self, cx: &mut Context<Self>) {
        let wanted = self.settings.wants_tray();
        let update = cx.background_spawn(tray::update(wanted));
        cx.spawn(async move |this, cx| {
            if let Err(error) = update.await {
                let _ = this.update(cx, |_, cx| {
                    cx.emit(Notice {
                        title: "Could not start the tray icon".into(),
                        text: error.into(),
                        about: Vec::new(),
                        quiet: false,
                    });
                });
            }
        })
        .detach();
    }
}

fn store(changes: &[Change]) -> io::Result<Settings> {
    Settings::update(|settings| changes.iter().for_each(|change| change(settings)))
}
