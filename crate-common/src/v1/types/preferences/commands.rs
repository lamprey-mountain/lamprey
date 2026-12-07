//! custom slash commands

use lamprey_macros::record;

/// user-defined custom slash commands
#[record]
#[derive(Default)]
pub struct PreferencesCommands {}

pub enum CommandAction {
    // navigate
    // send message
}
