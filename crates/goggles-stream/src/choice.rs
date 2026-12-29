//! What the pilot picked to show, as saved in the settings.

#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    /// Windows: a monitor by number.
    Monitor(usize),
    /// Windows: a window by program and title.
    Window { exe: String, title: String },
    /// Linux: what was picked in the desktop's own dialog (a window, or a whole screen), found again by
    /// the portal's restore token.
    Picked { window: bool, token: String },
}
