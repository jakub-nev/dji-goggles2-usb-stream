//! The desktop's own "share a window or screen" dialog (the ScreenCast portal): on Wayland the only way to
//! capture anything. `open` may show the dialog, so only the pilot's own clicks and the app's start call it.
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, ResponseError, Session};
use std::os::fd::OwnedFd;

/// What was picked. The desktop shares it until this is dropped.
pub struct Picked {
    pub window: bool,
    /// Finds the same source again without the dialog. Works once: every pick brings a new one.
    pub token: Option<String>,
    pub node: u32,
    share: Option<Share>,
}

struct Share {
    proxy: Screencast,
    session: Session<Screencast>,
}

impl Drop for Share {
    fn drop(&mut self) {
        let _ = pollster::block_on(self.session.close());
    }
}

/// Asks the desktop for a window or a screen. With a `token` it gives the same one again without a dialog
/// when it can, and shows the dialog when it can't. Blocks until the pilot answers.
pub fn open(token: Option<&str>) -> Result<Picked, String> {
    let failed = |e: ashpd::Error| match e {
        ashpd::Error::Response(ResponseError::Cancelled) => "nothing picked: click Change to pick a window or a screen".to_string(),
        e => format!("the desktop's screen sharing doesn't work ({e}): this app needs GNOME, or another desktop with the ScreenCast portal, on Wayland"),
    };
    pollster::block_on(async {
        let proxy = Screencast::new().await.map_err(failed)?;
        let session = proxy.create_session(Default::default()).await.map_err(failed)?;
        let share = Share { proxy, session }; // from here on, Drop closes the session
        let options = SelectSourcesOptions::default()
            .set_cursor_mode(CursorMode::EMBEDDED)
            .set_sources(SourceType::WINDOW | SourceType::MONITOR)
            .set_multiple(false)
            .set_persist_mode(PersistMode::ExplicitlyRevoked)
            .set_restore_token(token);
        share.proxy.select_sources(&share.session, options).await.map_err(failed)?;
        let picked = share.proxy.start(&share.session, None, Default::default()).await.and_then(|r| r.response()).map_err(failed)?;
        let stream = picked.streams().first().ok_or("the desktop shared nothing")?;
        Ok(Picked {
            window: stream.source_type() != Some(SourceType::MONITOR),
            token: picked.restore_token().map(String::from),
            node: stream.pipe_wire_node_id(),
            share: Some(share),
        })
    })
}

impl Picked {
    /// A new connection to PipeWire that sees only what was picked.
    pub fn remote(&self) -> Result<OwnedFd, String> {
        let share = self.share.as_ref().ok_or("nothing is shared")?;
        pollster::block_on(share.proxy.open_pipe_wire_remote(&share.session, Default::default()))
            .map_err(|e| format!("can't get the picture from the desktop: {e}"))
    }

    #[cfg(test)]
    pub fn fake(window: bool, token: &str) -> Picked {
        Picked { window, token: Some(token.into()), node: 0, share: None }
    }

    /// As the app's window names it (view::name).
    pub fn label(&self) -> &'static str {
        if self.window { "a window" } else { "Whole screen" }
    }
}
