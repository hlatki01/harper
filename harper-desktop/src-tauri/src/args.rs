use clap::{Parser, Subcommand};

#[derive(Parser)]
pub struct Args {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    Highlighter {
        #[arg(long)]
        no_parent: bool,
    },
    // Runs the application only showing the popup window for an example suggestion. Useful for
    // making visual modifications to the popup window.
    PopupDebug,
    /// Prints what the app with this process ID exposes through Accessibility, to debug editors
    /// Harper cannot read. Run through the app bundle so it has the Accessibility permission.
    #[cfg(target_os = "macos")]
    AxProbe {
        pid: i32,
        /// Also rewrite the focused editor to this text, through the same path a correction uses.
        replace_with: Option<String>,
    },
}
