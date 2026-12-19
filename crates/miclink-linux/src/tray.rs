use crate::{config::Transport, server::ConnectionState};
use ksni::{
    menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, SubMenu},
    Icon, MenuItem, OfflineReason, ToolTip, Tray,
};
use std::sync::{Arc, LazyLock};
use tokio::sync::{mpsc, Notify};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    ToggleMute,
    ToggleNoise,
    Gain(i32),
    Transport(Transport),
    ToggleDefault,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub mode: Transport,
    pub connection: ConnectionState,
    pub local_muted: bool,
    pub rnnoise: bool,
    pub gain_mdb: i32,
    pub set_default: bool,
    pub changing: bool,
    pub closing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Color {
    Waiting,
    Connected,
    Muted,
}

impl Snapshot {
    fn visual(&self) -> (Color, String) {
        if self.closing {
            return (Color::Waiting, "Cerrando MicLink".into());
        }
        if self.changing {
            return (Color::Waiting, "Cambiando transporte".into());
        }
        match &self.connection {
            ConnectionState::Error(error) => (Color::Waiting, format!("Error: {error}")),
            ConnectionState::Waiting | ConnectionState::AwaitControl => {
                (Color::Waiting, format!("Esperando ({})", self.mode.label()))
            }
            ConnectionState::Connected { .. } if self.local_muted => {
                (Color::Muted, "Silenciado localmente".into())
            }
            ConnectionState::Connected { remote_muted: true } => {
                (Color::Muted, "Silenciado desde teléfono".into())
            }
            ConnectionState::Connected {
                remote_muted: false,
            } => (
                Color::Connected,
                format!("Conectado ({})", self.mode.label()),
            ),
        }
    }
}

fn microphone(rgb: [u8; 3]) -> Icon {
    let [r, g, b] = rgb;
    let mut data = Vec::with_capacity(32 * 32 * 4);
    for y in 0i32..32 {
        for x in 0i32..32 {
            let dx = (2 * x - 31).abs();
            let cap = dx * dx + (2 * y - 19).clamp(-7, 7).abs().min(7).pow(2) <= 64;
            let body = dx <= 7 && (6..=16).contains(&y) && ((8..=14).contains(&y) || cap);
            let d = (2 * x - 31).pow(2) + (2 * y - 29).pow(2);
            let arc = y >= 14 && (158..=360).contains(&d) && y <= 24;
            let stem = dx <= 2 && (23..=28).contains(&y);
            let base = dx <= 11 && (28..=29).contains(&y);
            let opaque = body || arc || stem || base;
            let pixel = if opaque { [255, r, g, b] } else { [0, 0, 0, 0] };
            data.extend_from_slice(&pixel);
        }
    }
    Icon {
        width: 32,
        height: 32,
        data,
    }
}

static ICONS: LazyLock<[Icon; 3]> = LazyLock::new(|| {
    [
        microphone([140, 150, 160]),
        microphone([33, 200, 177]),
        microphone([235, 101, 65]),
    ]
});

const GAINS: [i32; 5] = [-6000, 0, 3000, 6000, 10000];
const MODES: [Transport; 2] = [Transport::Usb, Transport::Bt];

pub struct MicLinkTray {
    pub snapshot: Snapshot,
    commands: mpsc::Sender<Command>,
    shutdown: CancellationToken,
    refresh: Arc<Notify>,
}

impl MicLinkTray {
    pub fn new(
        snapshot: Snapshot,
        commands: mpsc::Sender<Command>,
        shutdown: CancellationToken,
        refresh: Arc<Notify>,
    ) -> Self {
        LazyLock::force(&ICONS);
        Self {
            snapshot,
            commands,
            shutdown,
            refresh,
        }
    }

    fn send(&self, command: Command) {
        if let Err(error) = self.commands.try_send(command) {
            eprintln!("Orden de bandeja: {error}");
        }
    }

    fn gain_menu(&self) -> MenuItem<Self> {
        let mut values = GAINS.to_vec();
        if !values.contains(&self.snapshot.gain_mdb) {
            values.push(self.snapshot.gain_mdb);
        }
        let selected = values
            .iter()
            .position(|value| *value == self.snapshot.gain_mdb)
            .unwrap_or(0);
        let options = values
            .iter()
            .map(|value| RadioItem {
                label: format!("{:+} dB", *value as f32 / 1000.0).replace("+0 dB", "0 dB"),
                enabled: !self.snapshot.closing,
                ..Default::default()
            })
            .collect();
        SubMenu {
            label: "Ganancia".into(),
            enabled: !self.snapshot.closing,
            submenu: vec![RadioGroup {
                selected,
                options,
                select: Box::new(move |tray: &mut Self, index| {
                    if let Some(value) = values.get(index) {
                        tray.send(Command::Gain(*value));
                    }
                }),
            }
            .into()],
            ..Default::default()
        }
        .into()
    }

    fn mode_menu(&self) -> MenuItem<Self> {
        let enabled = !self.snapshot.changing && !self.snapshot.closing;
        SubMenu {
            label: "Transporte".into(),
            enabled,
            submenu: vec![RadioGroup {
                selected: usize::from(self.snapshot.mode == Transport::Bt),
                options: ["USB (ADB)", "Bluetooth (RFCOMM)"]
                    .into_iter()
                    .map(|label| RadioItem {
                        label: label.into(),
                        enabled,
                        ..Default::default()
                    })
                    .collect(),
                select: Box::new(|tray: &mut Self, index| {
                    if let Some(mode) = MODES.get(index) {
                        tray.send(Command::Transport(*mode));
                    }
                }),
            }
            .into()],
            ..Default::default()
        }
        .into()
    }

    fn check(&self, label: &str, checked: bool, command: Command) -> MenuItem<Self> {
        CheckmarkItem {
            label: label.into(),
            enabled: !self.snapshot.closing,
            checked,
            activate: Box::new(move |tray: &mut Self| tray.send(command)),
            ..Default::default()
        }
        .into()
    }
}

impl Tray for MicLinkTray {
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "miclink".into()
    }

    fn title(&self) -> String {
        "MicLink".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        let [waiting, connected, muted] = &*ICONS;
        vec![match self.snapshot.visual().0 {
            Color::Waiting => waiting,
            Color::Connected => connected,
            Color::Muted => muted,
        }
        .clone()]
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "MicLink".into(),
            description: self.snapshot.visual().1,
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: self.snapshot.visual().1,
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            self.check(
                "Silenciar micrófono",
                self.snapshot.local_muted,
                Command::ToggleMute,
            ),
            self.check(
                "Supresión de ruido (RNNoise)",
                self.snapshot.rnnoise,
                Command::ToggleNoise,
            ),
            self.gain_menu(),
            self.mode_menu(),
            self.check(
                "Fijar como micrófono predeterminado",
                self.snapshot.set_default,
                Command::ToggleDefault,
            ),
            MenuItem::Separator,
            StandardItem {
                label: "Salir".into(),
                activate: Box::new(|tray: &mut Self| tray.shutdown.cancel()),
                ..Default::default()
            }
            .into(),
        ]
    }

    fn watcher_offline(&self, reason: OfflineReason) -> bool {
        eprintln!("Bandeja fuera de línea: {reason:?}");
        true
    }

    fn watcher_online(&self) {
        self.refresh.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> Snapshot {
        Snapshot {
            mode: Transport::Usb,
            connection: ConnectionState::Waiting,
            local_muted: false,
            rnnoise: false,
            gain_mdb: 0,
            set_default: false,
            changing: false,
            closing: false,
        }
    }

    #[test]
    fn state_transitions() {
        let mut state = snapshot();
        assert_eq!(state.visual(), (Color::Waiting, "Esperando (USB)".into()));
        state.connection = ConnectionState::AwaitControl;
        assert_eq!(state.visual().0, Color::Waiting);
        state.connection = ConnectionState::Connected {
            remote_muted: false,
        };
        assert_eq!(state.visual().0, Color::Connected);
        state.connection = ConnectionState::Connected { remote_muted: true };
        assert_eq!(state.visual().1, "Silenciado desde teléfono");
        state.local_muted = true;
        assert_eq!(state.visual().1, "Silenciado localmente");
        state.changing = true;
        assert_eq!(state.visual().1, "Cambiando transporte");
        state.changing = false;
        state.connection = ConnectionState::Error("prueba".into());
        assert_eq!(state.visual().1, "Error: prueba");
        state.connection = ConnectionState::Waiting;
        state.mode = Transport::Bt;
        assert_eq!(state.visual().1, "Esperando (Bluetooth)");
    }

    #[tokio::test]
    async fn icons_and_watcher_recovery() {
        let (tx, mut rx) = mpsc::channel(1);
        let close = CancellationToken::new();
        let refresh = Arc::new(Notify::new());
        let mut tray = MicLinkTray::new(snapshot(), tx, close.clone(), refresh.clone());
        for (icon, rgb) in ICONS
            .iter()
            .zip([[140, 150, 160], [33, 200, 177], [235, 101, 65]])
        {
            assert_eq!((icon.width, icon.height, icon.data.len()), (32, 32, 4096));
            assert!(icon.data.chunks_exact(4).any(|pixel| pixel == [0, 0, 0, 0]));
            assert!(icon
                .data
                .chunks_exact(4)
                .any(|pixel| pixel == [255, rgb[0], rgb[1], rgb[2]]));
        }
        assert_ne!(ICONS[0].data, ICONS[1].data);
        assert_ne!(ICONS[1].data, ICONS[2].data);
        assert!(tray.watcher_offline(OfflineReason::No));
        tray.watcher_online();
        refresh.notified().await;
        tray.send(Command::ToggleMute);
        let menu = tray.menu();
        let Some(MenuItem::Standard(exit)) = menu.last() else {
            panic!("missing exit");
        };
        (exit.activate)(&mut tray);
        assert!(close.is_cancelled());
        assert_eq!(rx.recv().await, Some(Command::ToggleMute));
    }
}
