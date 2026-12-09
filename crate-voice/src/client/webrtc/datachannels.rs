use crate::prelude::*;
use str0m::Rtc;

/// datachannel registry
#[derive(Debug, Default)]
pub struct Datachannels {
    speaking: Option<SChannelId>,
}

impl Datachannels {
    /// create a new, empty registry
    pub fn new() -> Self {
        Self::default()
    }

    /// get the datachannel for speaking/voice activity messages
    ///
    /// users send `Speaking` to sfus. sfus send `SpeakingWithUserId` to each other and users.
    pub fn speaking(&self) -> Option<SChannelId> {
        self.speaking
    }

    pub fn handle(&mut self, event: &SEvent, rtc: &mut Rtc) {
        match event {
            SEvent::ChannelOpen(channel_id, _label) => {
                let Some(chan) = rtc.channel(*channel_id) else {
                    return;
                };
                let Some(config) = chan.config() else {
                    return;
                };
                if config.protocol == "speaking" {
                    self.speaking = Some(*channel_id);
                }
            }
            SEvent::ChannelClose(channel_id) => {
                if self.speaking == Some(*channel_id) {
                    self.speaking = None;
                }
            }
            _ => return,
        }
    }
}
