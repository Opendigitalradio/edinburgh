//! Shared control state. Only the receiver thread touches the RTL-SDR.

use std::sync::{mpsc, Arc, Mutex};

use edinburgh_air_receiver::dab::constants::{band_iii_channels, channel_frequency};
use serde::Serialize;

use crate::scan::ScanResult;

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Channel(String),
    Scan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Starting,
    Receiving,
    Switching,
    Scanning,
    Error,
}

#[derive(Clone, Serialize)]
pub struct Status {
    pub state: Phase,
    /// Channel being received or targeted by the current operation.
    pub channel: String,
    /// Channel to restore after scanning.
    pub selected_channel: String,
    pub frequency_hz: u32,
    pub last_error: Option<String>,
    pub scan: ScanStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanState {
    NotStarted,
    Running,
    Complete,
    Failed,
}

#[derive(Clone, Serialize)]
pub struct ScanStatus {
    pub state: ScanState,
    pub current_channel: Option<String>,
    pub completed_blocks: usize,
    pub total_blocks: usize,
    pub ensembles: Vec<ScanResult>,
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct Control {
    state: Arc<Mutex<Status>>,
    commands: mpsc::SyncSender<Command>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SubmitError {
    Busy,
    Unavailable,
}

impl Control {
    pub fn new(channel: &str) -> (Self, mpsc::Receiver<Command>) {
        let (commands, receiver) = mpsc::sync_channel(1);
        let state = Status {
            state: Phase::Starting,
            channel: channel.into(),
            selected_channel: channel.into(),
            frequency_hz: channel_frequency(channel).expect("validated channel"),
            last_error: None,
            scan: ScanStatus {
                state: ScanState::NotStarted,
                current_channel: None,
                completed_blocks: 0,
                total_blocks: band_iii_channels().len(),
                ensembles: Vec::new(),
                error: None,
            },
        };
        (
            Self {
                state: Arc::new(Mutex::new(state)),
                commands,
            },
            receiver,
        )
    }

    pub fn status(&self) -> Status {
        self.state.lock().unwrap().clone()
    }

    // Reserve the operation under the same lock as the status check: simultaneous
    // HTTP requests must never queue a second operation behind an ongoing scan.
    pub fn submit(&self, command: Command) -> Result<(), SubmitError> {
        let mut state = self.state.lock().unwrap();
        match state.state {
            Phase::Receiving => {}
            Phase::Error => return Err(SubmitError::Unavailable),
            _ => return Err(SubmitError::Busy),
        }
        let scanning = matches!(command, Command::Scan);
        let target = match &command {
            Command::Channel(channel) => Some(channel.clone()),
            Command::Scan => None,
        };
        self.commands
            .try_send(command)
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => SubmitError::Busy,
                mpsc::TrySendError::Disconnected(_) => SubmitError::Unavailable,
            })?;
        state.state = if scanning {
            Phase::Scanning
        } else {
            Phase::Switching
        };
        state.last_error = None;
        if let Some(channel) = target {
            state.frequency_hz = channel_frequency(&channel).expect("validated channel");
            state.selected_channel = channel.clone();
            state.channel = channel;
        }
        if scanning {
            state.scan = ScanStatus {
                state: ScanState::Running,
                current_channel: None,
                completed_blocks: 0,
                total_blocks: band_iii_channels().len(),
                ensembles: Vec::new(),
                error: None,
            };
        }
        Ok(())
    }

    pub fn receiving(&self, channel: &str) {
        let mut state = self.state.lock().unwrap();
        state.state = Phase::Receiving;
        state.channel = channel.into();
        state.selected_channel = channel.into();
        state.frequency_hz = channel_frequency(channel).expect("validated channel");
    }

    pub fn scan_progress(&self, channel: &str, completed: usize, result: Option<ScanResult>) {
        let mut state = self.state.lock().unwrap();
        state.channel = channel.into();
        state.frequency_hz = channel_frequency(channel).expect("validated scan channel");
        state.scan.current_channel = Some(channel.into());
        state.scan.completed_blocks = completed;
        if let Some(result) = result {
            state.scan.ensembles.push(result);
        }
    }

    pub fn scan_finished(&self, error: Option<String>) {
        let mut state = self.state.lock().unwrap();
        state.scan.state = if error.is_some() {
            ScanState::Failed
        } else {
            ScanState::Complete
        };
        state.scan.current_channel = None;
        state.scan.error = error.clone();
        state.last_error = error;
        // Remain busy until the worker has restored the live stream.
        state.state = Phase::Switching;
        state.channel = state.selected_channel.clone();
        state.frequency_hz = channel_frequency(&state.channel).expect("validated channel");
    }

    pub fn failed(&self, error: String) {
        let mut state = self.state.lock().unwrap();
        state.state = Phase::Error;
        state.last_error = Some(error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserves_operations_and_remains_busy_until_reception_resumes() {
        let (control, commands) = Control::new("12C");
        assert_eq!(control.submit(Command::Scan), Err(SubmitError::Busy));
        control.receiving("12C");
        control.submit(Command::Scan).unwrap();
        assert_eq!(commands.try_recv().unwrap(), Command::Scan);
        assert_eq!(
            control.submit(Command::Channel("9D".into())),
            Err(SubmitError::Busy)
        );
        control.scan_progress("5A", 1, None);
        control.scan_finished(Some("scan failed".into()));
        assert_eq!(control.status().scan.state, ScanState::Failed);
        assert_eq!(control.submit(Command::Scan), Err(SubmitError::Busy));
        control.receiving("12C");
        assert_eq!(control.status().last_error.as_deref(), Some("scan failed"));
        control.submit(Command::Channel("9D".into())).unwrap();
        assert_eq!(commands.try_recv().unwrap(), Command::Channel("9D".into()));
        control.receiving("9D");
        assert_eq!(control.status().frequency_hz, 208_064_000);
    }

    #[test]
    fn closed_worker_does_not_accept_commands_or_change_status() {
        let (control, commands) = Control::new("12C");
        control.receiving("12C");
        drop(commands);
        assert_eq!(control.submit(Command::Scan), Err(SubmitError::Unavailable));
        assert_eq!(control.status().state, Phase::Receiving);
    }
}
