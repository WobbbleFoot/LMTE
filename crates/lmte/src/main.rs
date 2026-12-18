//! LMTE: a Notepad-style Markdown editor for Linux (GTK 4, GtkSourceView 5).
//!
//! This crate is the application shell: windows with the tab strip as the
//! titlebar, menus and formatting controls, the status bar, dialogs, files,
//! single instance, settings and theme, session restore and drafts. The text
//! area is `lmte_view::MarkdownView`.

mod app;
mod bench;
mod dialogs;
mod editing;
mod files;
mod findbar;
mod fonts;
mod opener;
mod persist;
/// `LMTE_SELFTEST` automation: compiled only with debug assertions.
#[cfg(debug_assertions)]
mod selftest;
mod session_plan;
mod settings_page;
mod shortcuts;
mod shutdown;
mod tab;
mod tabstrip;
mod text;
mod theme;
mod trace;
mod vulkan;
mod window;

#[cfg(test)]
mod testutil;

fn main() -> gtk4::glib::ExitCode {
    trace::init();
    // Before any GLib or GTK call: the Vulkan loader reads it when GTK
    // creates its Vulkan instance, and nothing may read the environment
    // while it is written.
    vulkan::limit_drivers();
    trace::phase("vulkan");
    app::run()
}
