mod bpm_edit_window;
pub mod cli;
mod device_setting_window;
mod main_window;
mod midi_drum_channel_assignment_window;
mod midi_output_configuration_window;
mod program;
mod source_estimation;
mod spc_load_configuration_window;
mod srcn_ch_routing_window;
mod srcn_window;
mod types;

use crate::bpm_edit_window::*;
use crate::device_setting_window::*;
use crate::main_window::*;
use crate::midi_drum_channel_assignment_window::*;
use crate::midi_output_configuration_window::*;
use crate::program::*;
use crate::source_estimation::*;
use crate::spc_load_configuration_window::*;
use crate::srcn_ch_routing_window::*;
use crate::srcn_window::*;
use crate::types::*;
use atomic_float::AtomicF64;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, Stream, StreamConfig};
use fixed_resample::ReadStatus;
use iced::keyboard::key::Named;
use iced::widget::{center, space};
use iced::{event, window, Subscription, Task, Theme};
use midir::{MidiOutput, MidiOutputConnection};
use rfd::AsyncFileDialog;
use rimd::{
    Event as MidiEvent, MetaEvent, MidiMessage, SMFFormat, SMFWriter, Track, TrackEvent, SMF,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::io::BufWriter;
use std::num::NonZero;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::Duration;
use std::time::Instant;

use spc700::decoder::*;
use spc700::spc::*;
use spc700::spc_file::*;
use spc700::types::*;

/// タイトル文字列
const SPC2MIDI2_TITLE_STR: &'static str = "spc2midi-tsuu";
/// SPCの出力サンプリングレート
const SPC_SAMPLING_RATE: u32 = 32000;
/// PCM正規化定数（note: SPCのデコーダ出力幅は15bit）
const PCM_NORMALIZE_CONST: f32 = 1.0 / 16384.0;
/// 64KHz周期のクロックサイクル SPCのクロック(1.024MHz)を64KHzで割って得られる = 1024000 / 64000
const CLOCK_TICK_CYCLE_64KHZ: u32 = 16;
/// 64kHz間隔に相当するナノ秒
const CLOCK_TICK_CYCLE_64KHZ_NANOSEC: u64 = 15625;
/// 32kHz間隔に相当するナノ秒
const CLOCK_TICK_CYCLE_32KHZ_NANOSEC: u64 = 2 * CLOCK_TICK_CYCLE_64KHZ_NANOSEC;
/// MIDIメッセージ：ノートオン
const MIDIMSG_NOTE_ON: u8 = 0x90;
/// MIDIメッセージ：ノートオフ
const MIDIMSG_NOTE_OFF: u8 = 0x80;
/// MIDIメッセージ：コントロールチェンジ
const MIDIMSG_CONTROL_CHANGE: u8 = 0xB0;
/// MIDIメッセージ：プログラムチェンジ
const MIDIMSG_PROGRAM_CHANGE: u8 = 0xC0;
/// MIDIメッセージ：チャンネルモードメッセージ
const MIDIMSG_MODE: u8 = 0xB0;
/// MIDIメッセージ：ピッチベンド
const MIDIMSG_PITCH_BEND: u8 = 0xE0;
/// MIDIチェンネルモードメッセージ：オールサウンドオフ
const MIDIMSG_MODE_ALL_SOUND_OFF: u8 = 0x78;
/// MIDIチェンネルモードメッセージ：オールノートオフ
const MIDIMSG_MODE_ALL_NOTES_OFF: u8 = 0x7B;
/// MIDIコントロールチェンジ：RPN LSB
const MIDICC_RPN_LSB: u8 = 0x64;
/// MIDIコントロールチェンジ：RPN MSB
const MIDICC_RPN_MSB: u8 = 0x65;
/// MIDIコントロールチェンジ：RPN データエントリーLSB
const MIDICC_RPN_DATA_ENTRY_LSB: u8 = 0x06;
/// MIDIコントロールチェンジ：RPN データエントリーMSB
const MIDICC_RPN_DATA_ENTRY_MSB: u8 = 0x26;
/// MIDI System Exclusive：GMシステムオン
const MIDIMSG_SYSEX_GMLEVEL1_SYSTEM_ON: [u8; 6] = [0xF0, 0x7E, 0x7F, 0x09, 0x01, 0xF7];
/// MIDI System Exclusive：GMシステムオフ
const MIDIMSG_SYSEX_GMLEVEL1_SYSTEM_OFF: [u8; 6] = [0xF0, 0x7E, 0x7F, 0x09, 0x02, 0xF7];
/// MIDI System Exclusive：GM2システムオン
const MIDIMSG_SYSEX_GMLEVEL2_SYSTEM_ON: [u8; 6] = [0xF0, 0x7E, 0x7F, 0x09, 0x03, 0xF7];
/// MIDI System Exclusive：GSリセット
const MIDIMSG_SYSEX_GS_RESET: [u8; 11] = [
    0xF0, 0x41, 0x10, 0x42, 0x12, 0x40, 0x00, 0x7F, 0x00, 0x41, 0xF7,
];
/// MIDI System Exclusive：XGシステムオン
const MIDIMSG_SYSEX_XG_SYSTEM_ON: [u8; 9] = [0xF0, 0x43, 0x10, 0x4C, 0x00, 0x00, 0x7E, 0x00, 0xF7];
/// MIDIをプレビューする際に使用するチャンネル
const MIDI_PREVIEW_CHANNEL: u8 = 0;
/// MIDIをプレビューする時間(msec)
const MIDI_PREVIEW_DURATION_MSEC: u64 = 500;
/// デフォルトの音源の分析時間(sec)
const DEFAULT_ANALYZING_TIME_SEC: u32 = 120;
/// 1オクターブに相当するノート(9bit小数部の固定小数)
const OCTAVE_NOTE: u16 = 12 << 9;

#[derive(Debug, Clone)]
pub enum Message {
    OpenMainWindow,
    MainWindowOpened(window::Id),
    OpenMIDIOutpoutConfigurationWindow,
    MIDIOutpoutConfigurationWindowOpened(window::Id),
    OpenDeviceSettingWindow,
    SampleListOrderChanged(SampleListOrder),
    SampleListRowColorStyleChanged(SampleListRowColorStyle),
    DeviceWindowOpened(window::Id),
    OpenSRCNWindow(u8),
    SRCNWindowOpened(window::Id),
    OpenSRCNChannelRoutingWindow(u8),
    SRCNChannelRoutingWindowOpened(window::Id),
    OpenMIDIDrumChannelAssignmentWindow,
    MIDIDrumChannelAssignmentWindowOpened(window::Id),
    OpenBPMEditWindow,
    BPMEditWindowOpened(window::Id),
    OpenSPCLoadConfigrationWindow,
    SPCLoadConfigrationWindowOpened(window::Id),
    WindowClosed(window::Id),
    OpenFile,
    FileOpened(Result<(PathBuf, LoadedFile), Error>),
    SaveSMF,
    SMFSaved(Result<(), Error>),
    SaveJSON,
    JSONSaved(Result<(), Error>),
    MenuSelected,
    EventOccurred(iced::Event),
    ReceivedSRCNPlayStartRequest(u8),
    SRCNPlayLoopFlagToggled(bool),
    SRCNPlayVolumeChanged(u8),
    ReceivedPlayStartRequest,
    ReceivedPlayStopRequest,
    SRCNChannelListFlagToggled(usize, bool),
    SPCMuteFlagToggled(bool),
    MIDIMuteFlagToggled(bool),
    SRCNMuteFlagToggled(u8, bool),
    SoloSRCN(u8),
    ProgramSelected(u8, Program, Option<window::Id>),
    ProgramSearchboxInputed(window::Id, String),
    ProgramSearchboxClosed(window::Id),
    SRCNMIDIPreviewFlagToggled(bool),
    PreviewPlaybackSpeedChanged(f64),
    ReceivedMIDIPreviewRequest(u8),
    CenterNoteIntChanged(u8, u8),
    CenterNoteFractionChanged(u8, f32),
    NoteOnVelocityChanged(u8, u8),
    PitchBendWidthChanged(u8, u8),
    EnablePitchBendFlagToggled(u8, bool),
    AutoPanFlagToggled(u8, bool),
    FixedPanChanged(u8, u8),
    AutoVolumeFlagToggled(u8, bool),
    FixedVolumeChanged(u8, u8),
    EnvelopeAsExpressionFlagToggled(u8, bool),
    EchoAsReverbFlagToggled(u8, bool),
    FixedReverbSendChanged(u8, u8),
    ChorusSendChanged(u8, u8),
    UpdateParameterAfterNoteOnFlagToggled(u8, bool),
    RetriggerNoteOnExceedPitchBendWidthFlagToggled(u8, bool),
    ChannelRoutingMuteChanged(u8, u8, bool),
    ChannelRoutingChanged(u8, u8, u8),
    ChannelRoutingReseted(u8),
    InstrumentNameChanged(u8, String),
    SRCNCenterNoteOctaveUpClicked(u8),
    SRCNCenterNoteOctaveDownClicked(u8),
    SRCNNoteEstimationClicked(u8),
    ReceivedSourceParameterUpdate,
    AudioOutputDeviceSelected(String),
    MIDIOutputPortSelected(String),
    MIDIOutputTicksPerQuarterChanged(u16),
    MIDIVolumeCurveChanged(VolumeCurve),
    MIDISystemChanged(MIDISystem),
    MIDIOutputUpdatePeriodChanged(u8),
    MIDIOutputDurationChanged(u64),
    MIDIOutputSPC700ClockUpFactorChanged(u32),
    MIDIOutputSplitDrumIntoSeparateTracksChanged(bool),
    MIDIOutputTrimLeadingNonEventsPeriodChanged(bool),
    MIDIPartModeChanged(u8, MIDIPartMode),
    MuteChannel(u8, bool),
    SoloChannel(u8),
    BPMChangedInList(usize, f32),
    BPMBeginTimeChangedInList(usize, u64),
    InsertNewBPMAddToList(usize),
    RemoveBPMFromList(usize),
    ReceivedBPMDoubleButtonClickedInList(usize),
    ReceivedBPMHalfButtonClickedInList(usize),
    ReceivedBPMAnalyzeRequest,
    ReceivedBPMChangePointAnalyzeRequest,
    ReceivedSRCNReanalyzeRequest,
    DisplaySourceIDTypeChanged(DisplaySourceIDType),
    DisplayNoteTypeChanged(DisplayNoteType),
    AudioLatencyMsecChanged(usize),
    SPCLoadAutoDrumDetectionChanged(bool),
    SPCLoadEnablePitchBendForDrumChanged(bool),
    SPCLoadAutoPitchBendRangeDetectionChanged(bool),
    SPCLoadFixedPitchBendWidthChanged(u8),
    SPCLoadPreserveSourceParameterChanged(bool),
    Tick,
}

pub struct App {
    theme: iced::Theme,
    main_window_id: window::Id,
    windows: BTreeMap<window::Id, Box<dyn SPC2MIDI2Window>>,
    spc_file: Option<Box<SPCFile>>,
    spc_file_path: Option<PathBuf>,
    source_infos: Arc<RwLock<BTreeMap<u8, SourceInformation>>>,
    source_parameter: Arc<RwLock<BTreeMap<u8, SourceParameter>>>,
    playback_status: Arc<RwLock<PlaybackStatus>>,
    midi_output_configure: Arc<RwLock<MIDIOutputConfigure>>,
    stream_device: Option<Device>,
    stream_config: Option<StreamConfig>,
    stream: Option<Stream>,
    spc_32k_ticks: Arc<AtomicU64>,
    midi_output_bytes: Arc<AtomicUsize>,
    stream_is_playing: Arc<AtomicBool>,
    midi_thread_running: Arc<AtomicBool>,
    audio_output_latency_msec: Arc<AtomicUsize>,
    midi_out_conn: Option<Arc<Mutex<MidiOutputConnection>>>,
    pcm_spc: Option<Arc<Mutex<Box<spc700::spc::SPC<spc700::sdsp::SDSP>>>>>,
    midi_spc: Option<Arc<Mutex<Box<spc700::spc::SPC<spc700::mididsp::MIDIDSP>>>>>,
    pcm_spc_on: Arc<AtomicBool>,
    midi_spc_on: Arc<AtomicBool>,
    midi_preview: Arc<AtomicBool>,
    preview_loop: Arc<AtomicBool>,
    preview_volume: Arc<AtomicU8>,
    channel_mute_flags: Arc<AtomicU8>,
    audio_out_device_name: Arc<RwLock<Option<String>>>,
    midi_out_port_name: Arc<RwLock<Option<String>>>,
    display_source_id_type: Arc<RwLock<DisplaySourceIDType>>,
    display_note_type: Arc<RwLock<DisplayNoteType>>,
    preview_playback_speed: Arc<AtomicF64>,
    spc_load_config: Arc<RwLock<SPCLoadConfigure>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExportInformation {
    /// 出力ツール情報
    tool_information: String,
    /// MIDI出力設定
    midi_output_configure: MIDIOutputConfigure,
    /// 音源パラメータ割当
    source_parameter: BTreeMap<u8, SourceParameter>,
}

/// 読み込んだデータ
#[derive(Clone, Debug)]
pub enum LoadedFile {
    SPCFile(Vec<u8>),
    JSONFile(String),
}

/// GSでchをドラムパートのMAP1に設定するSystem Exclusiveメッセージを生成
fn generate_gs_part_mode_sysex_message(ch: u8, mode: &GSPartMode) -> Vec<u8> {
    // GSチェックサムの計算
    fn gs_checksum(data: &[u8]) -> u8 {
        let sum: u16 = data.iter().map(|&x| x as u16).sum();
        ((128 - (sum % 128)) % 128) as u8
    }

    // パートのアドレスに変換:
    // ch 0  -> 1
    // ...
    // ch 8  -> 9
    // ch 9  -> 0
    // ch 10 -> A
    // ...
    // ch 16 -> F
    let part = if ch == 9 {
        0x00
    } else if ch < 9 {
        ch + 1
    } else {
        ch
    };

    let address = [0x40, 0x10 | part, 0x15];

    // パートモード
    let data = mode.clone() as u8;

    vec![
        0xF0,
        0x41, // Roland ID
        0x10, // Device ID
        0x42, // GS model ID
        0x12, // DT1
        address[0],
        address[1],
        address[2],
        data,
        gs_checksum(&[address[0], address[1], address[2], data]),
        0xF7,
    ]
}

/// XGでchをドラムパートのDrum setup2に設定するSystem Exclusiveメッセージを生成
fn generate_xg_part_mode_sysex_message(ch: u8, mode: &XGPartMode) -> Vec<u8> {
    vec![
        0xF0,
        0x43, // Yamaha ID
        0x10, // Device number
        0x4C, // XG model ID
        0x08,
        ch,
        0x07,
        mode.clone() as u8,
        0xF7,
    ]
}

impl Default for App {
    fn default() -> Self {
        // 出力オーディオデバイスの初期設定
        let host = cpal::default_host();
        let (device, stream_config) = if let Some(device) = host.default_output_device() {
            if let Ok(config) = device.default_output_config() {
                (Some(device), Some(Into::<StreamConfig>::into(config)))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };
        // MIDIの初期接続設定
        let (midi_out_port_name, midi_out_conn) =
            if let Ok(midi_out) = MidiOutput::new(SPC2MIDI2_TITLE_STR) {
                let midi_out_ports = midi_out.ports();
                if midi_out_ports.len() > 0 {
                    let default_midi_port_name = &midi_out_ports[0];
                    let port_name = Some(midi_out.port_name(default_midi_port_name).unwrap());
                    let midi_out_conn =
                        match midi_out.connect(default_midi_port_name, SPC2MIDI2_TITLE_STR) {
                            Ok(conn) => Some(Arc::new(Mutex::new(conn))),
                            Err(_) => None,
                        };
                    (port_name, midi_out_conn)
                } else {
                    (None, None)
                }
            } else {
                (None, None)
            };
        Self {
            theme: iced::Theme::Dark,
            main_window_id: window::Id::unique(),
            windows: BTreeMap::new(),
            spc_file: None,
            spc_file_path: None,
            source_infos: Arc::new(RwLock::new(BTreeMap::new())),
            source_parameter: Arc::new(RwLock::new(BTreeMap::new())),
            playback_status: Arc::new(RwLock::new(PlaybackStatus::new())),
            midi_output_configure: Arc::new(RwLock::new(MIDIOutputConfigure::new())),
            stream_config: stream_config,
            stream_device: device.clone(),
            stream: None,
            spc_32k_ticks: Arc::new(AtomicU64::new(0)),
            midi_output_bytes: Arc::new(AtomicUsize::new(0)),
            stream_is_playing: Arc::new(AtomicBool::new(false)),
            midi_thread_running: Arc::new(AtomicBool::new(false)),
            audio_output_latency_msec: Arc::new(AtomicUsize::new(200)),
            midi_out_conn: midi_out_conn,
            pcm_spc: None,
            midi_spc: None,
            pcm_spc_on: Arc::new(AtomicBool::new(true)),
            midi_spc_on: Arc::new(AtomicBool::new(true)),
            midi_preview: Arc::new(AtomicBool::new(true)),
            preview_loop: Arc::new(AtomicBool::new(true)),
            preview_volume: Arc::new(AtomicU8::new(10)),
            channel_mute_flags: Arc::new(AtomicU8::new(0)),
            audio_out_device_name: Arc::new(RwLock::new(if let Some(device) = device {
                Some({
                    let desc = device.description().expect("Failed to get device name");
                    if let Some(driver) = desc.driver() {
                        format!("{} ({})", desc.name(), driver)
                    } else {
                        format!("{}", desc.name())
                    }
                })
            } else {
                None
            })),
            midi_out_port_name: Arc::new(RwLock::new(midi_out_port_name)),
            display_source_id_type: Arc::new(RwLock::new(DisplaySourceIDType::StartAddress)),
            display_note_type: Arc::new(RwLock::new(DisplayNoteType::NoteNumber)),
            preview_playback_speed: Arc::new(AtomicF64::new(1.0)),
            spc_load_config: Arc::new(RwLock::new(SPCLoadConfigure::new())),
        }
    }
}

impl App {
    pub fn new() -> (Self, Task<Message>) {
        (
            App { ..App::default() },
            Task::done(Message::OpenMainWindow),
        )
    }

    pub fn title(&self, id: window::Id) -> String {
        self.windows
            .get(&id)
            .map(|window| window.title().clone())
            .unwrap_or_default()
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::OpenMainWindow => {
                let (id, open) = window::open(window::Settings {
                    icon: Some(
                        window::icon::from_file_data(
                            include_bytes!(concat!(
                                env!("CARGO_MANIFEST_DIR"),
                                "/spc2midi-tsuu.ico"
                            )),
                            None,
                        )
                        .expect("failed to load ico file"),
                    ),
                    size: iced::Size::new(500.0, 600.0),
                    ..Default::default()
                });
                let window = MainWindow::new(
                    format!("{} {}", SPC2MIDI2_TITLE_STR, env!("CARGO_PKG_VERSION")),
                    self.theme.clone(),
                    self.source_infos.clone(),
                    self.source_parameter.clone(),
                    self.playback_status.clone(),
                    self.pcm_spc_on.clone(),
                    self.midi_spc_on.clone(),
                    self.channel_mute_flags.clone(),
                    self.display_source_id_type.clone(),
                    self.display_note_type.clone(),
                    self.preview_playback_speed.clone(),
                    self.stream_is_playing.clone(),
                );
                self.main_window_id = id;
                self.windows.insert(id, Box::new(window));
                return open.map(Message::MainWindowOpened);
            }
            Message::MainWindowOpened(_id) => {}
            Message::OpenMIDIOutpoutConfigurationWindow => {
                let (id, open) = window::open(window::Settings {
                    size: iced::Size::new(500.0, 650.0),
                    ..Default::default()
                });
                self.windows.insert(
                    id,
                    Box::new(MIDIOutputConfigurationWindow::new(
                        self.midi_output_configure.clone(),
                    )),
                );
                return open.map(Message::MIDIOutpoutConfigurationWindowOpened);
            }
            Message::MIDIOutpoutConfigurationWindowOpened(_id) => {}
            Message::OpenDeviceSettingWindow => {
                let (id, open) = window::open(window::Settings {
                    size: iced::Size::new(500.0, 300.0),
                    ..Default::default()
                });
                self.windows.insert(
                    id,
                    Box::new(DeviceSettingWindow::new(
                        self.audio_out_device_name.clone(),
                        self.midi_out_port_name.clone(),
                        self.audio_output_latency_msec.clone(),
                    )),
                );
                return open.map(Message::DeviceWindowOpened);
            }
            Message::SampleListOrderChanged(order) => {
                if let Some(window) = self.windows.get_mut(&self.main_window_id) {
                    let main_window: &mut MainWindow =
                        window.as_mut().as_any_mut().downcast_mut().unwrap();
                    main_window.sample_list_order = order;
                }
            }
            Message::SampleListRowColorStyleChanged(style) => {
                if let Some(window) = self.windows.get_mut(&self.main_window_id) {
                    let main_window: &mut MainWindow =
                        window.as_mut().as_any_mut().downcast_mut().unwrap();
                    main_window.row_color_style = style;
                }
            }
            Message::DeviceWindowOpened(_id) => {}
            Message::OpenSRCNWindow(srn_no) => {
                let (id, open) = window::open(window::Settings {
                    size: iced::Size::new(800.0, 850.0),
                    ..Default::default()
                });
                let infos = self.source_infos.read().unwrap();
                if let Some(source) = infos.get(&srn_no) {
                    let window = SRCNWindow::new(
                        id,
                        format!(
                            "SRCN {}: 0x{:04X} - 0x{:04X}",
                            srn_no, source.start_address, source.end_address
                        ),
                        srn_no,
                        source,
                        self.source_parameter.clone(),
                        self.midi_preview.clone(),
                        self.preview_loop.clone(),
                        self.preview_volume.clone(),
                        self.stream_is_playing.clone(),
                    );
                    self.windows.insert(id, Box::new(window));
                    return open.map(Message::SRCNWindowOpened);
                }
            }
            Message::SRCNWindowOpened(_id) => {}
            Message::OpenSRCNChannelRoutingWindow(srn_no) => {
                let (id, open) = window::open(window::Settings {
                    size: iced::Size::new(350.0, 350.0),
                    ..Default::default()
                });
                let infos = self.source_infos.read().unwrap();
                if let Some(source) = infos.get(&srn_no) {
                    let window = SRCNChannelRoutingWindow::new(
                        format!("SRCN 0x{:02X} Channel Routing", srn_no),
                        srn_no,
                        source,
                        self.source_parameter.clone(),
                        self.midi_output_configure.clone(),
                    );
                    self.windows.insert(id, Box::new(window));
                    return open.map(Message::SRCNChannelRoutingWindowOpened);
                }
            }
            Message::SRCNChannelRoutingWindowOpened(_id) => {}
            Message::OpenMIDIDrumChannelAssignmentWindow => {
                let (id, open) = window::open(window::Settings {
                    size: iced::Size::new(300.0, 350.0),
                    ..Default::default()
                });
                let window = MIDIDrumChannelAssignmentWindow::new(
                    format!("Drum Channel Assignment"),
                    self.midi_output_configure.clone(),
                );
                self.windows.insert(id, Box::new(window));
                return open.map(Message::MIDIDrumChannelAssignmentWindowOpened);
            }
            Message::OpenBPMEditWindow => {
                let (id, open) = window::open(window::Settings {
                    size: iced::Size::new(500.0, 200.0),
                    ..Default::default()
                });
                let window = BPMEditWindow::new(
                    format!("Tempo (BPM) Edit"),
                    self.midi_output_configure.clone(),
                );
                self.windows.insert(id, Box::new(window));
                return open.map(Message::BPMEditWindowOpened);
            }
            Message::BPMEditWindowOpened(_id) => {}
            Message::MIDIDrumChannelAssignmentWindowOpened(_id) => {}
            Message::OpenSPCLoadConfigrationWindow => {
                let (id, open) = window::open(window::Settings {
                    size: iced::Size::new(600.0, 250.0),
                    ..Default::default()
                });
                let window = SPCLoadConfigurationWindow::new(self.spc_load_config.clone());
                self.windows.insert(id, Box::new(window));
                return open.map(Message::SPCLoadConfigrationWindowOpened);
            }
            Message::SPCLoadConfigrationWindowOpened(_id) => {}
            Message::WindowClosed(id) => {
                if id == self.main_window_id {
                    return iced::exit();
                }
            }
            Message::OpenFile => {
                // 再生中の場合は止める
                if self.stream_is_playing.load(Ordering::Relaxed) {
                    self.stream_play_stop().expect("Failed to stop play");
                }
                // すでに開いているメインウィンドウ以外を閉じる
                let mut tasks = vec![];
                for (id, _) in &self.windows {
                    if *id != self.main_window_id {
                        tasks.push(window::close(*id));
                    }
                }
                tasks.push(Task::perform(open_file(), Message::FileOpened));
                return Task::batch(tasks);
            }
            Message::FileOpened(result) => match result {
                Ok((path, data)) => {
                    match data {
                        LoadedFile::SPCFile(data) => {
                            if let Some(spc_file) = parse_spc_file(&data) {
                                // 再生中の場合は止める
                                if self.stream_is_playing.load(Ordering::Relaxed) {
                                    self.stream_play_stop().expect("Failed to stop play");
                                }
                                self.spc_file = Some(Box::new(spc_file.clone()));
                                // 音源情報を作り直す
                                if let Ok(mut infos) = self.source_infos.write() {
                                    *infos = BTreeMap::new();
                                }
                                if let Ok(mut params) = self.source_parameter.write() {
                                    if let Ok(spc_load_config) = self.spc_load_config.read() {
                                        if !spc_load_config.preserve_source_parameter {
                                            *params = BTreeMap::new();
                                        }
                                    }
                                }
                                if let Ok(mut config) = self.midi_output_configure.write() {
                                    config.beats_per_minutes = vec![(0, DEFAULT_MIDI_BPM)];
                                }
                                self.analyze_sources(
                                    if spc_file.header.duration > 0 {
                                        spc_file.header.duration as u32
                                    } else {
                                        DEFAULT_ANALYZING_TIME_SEC
                                    },
                                    &spc_file.header.spc_register,
                                    &spc_file.ram,
                                    &spc_file.dsp_register,
                                );
                                // SPCを生成
                                self.pcm_spc = Some(Arc::new(Mutex::new(Box::new({
                                    let mut spc = SPC::new();
                                    spc.initialize(
                                        &spc_file.header.spc_register,
                                        &spc_file.ram,
                                        &spc_file.dsp_register,
                                    );
                                    spc
                                }))));
                                self.midi_spc = Some(Arc::new(Mutex::new(Box::new({
                                    let mut spc = SPC::new();
                                    spc.initialize(
                                        &spc_file.header.spc_register,
                                        &spc_file.ram,
                                        &spc_file.dsp_register,
                                    );
                                    spc
                                }))));
                                // DSPティック数・MIDI出力サイズをリセット
                                self.spc_32k_ticks.store(0, Ordering::Relaxed);
                                self.midi_output_bytes.store(0, Ordering::Relaxed);
                                // メインウィンドウの表示更新
                                if let Some(window) = self.windows.get_mut(&self.main_window_id) {
                                    let main_window: &mut MainWindow =
                                        window.as_mut().as_any_mut().downcast_mut().unwrap();
                                    // ウィンドウタイトルに開いたファイル名を追記
                                    main_window.title = format!(
                                        "{} - {}",
                                        main_window.base_title,
                                        path.file_name().unwrap().to_str().unwrap()
                                    );
                                    // 全てのSRCNを表示
                                    main_window.showing_channel_srn_list = [true; 8];
                                }
                                // 出力時間をSPCの情報を元に設定
                                let mut config = self.midi_output_configure.write().unwrap();
                                config.output_duration_msec = if spc_file.header.duration > 0 {
                                    (spc_file.header.duration as u64) * 1000
                                } else {
                                    DEFAULT_OUTPUT_DURATION_MSEC
                                };
                                self.spc_file_path = Some(path);
                            }
                        }
                        LoadedFile::JSONFile(data) => {
                            match serde_json::from_str::<ExportInformation>(&data) {
                                Ok(json) => {
                                    // 読み込みに成功したら内部コンフィグとパラメータを更新
                                    let mut config = self.midi_output_configure.write().unwrap();
                                    let mut params = self.source_parameter.write().unwrap();
                                    *config = json.midi_output_configure;
                                    // 丸ごと上書きすると設定済みのkeyを消してしまうので追記
                                    for (key, value) in json.source_parameter {
                                        params.insert(key, value);
                                    }
                                }
                                Err(e) => {
                                    eprintln!("ERROR: failed to load json file: {:?}", e);
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    eprintln!("ERROR: failed to open file: {:?}", e);
                }
            },
            Message::SaveSMF => {
                if let Some(path) = &self.spc_file_path {
                    if let Some(smf) = self.create_smf() {
                        return Task::perform(
                            save_smf(
                                path.file_stem().unwrap().to_str().unwrap().to_owned() + ".mid",
                                smf,
                            ),
                            Message::SMFSaved,
                        );
                    }
                }
            }
            Message::SMFSaved(_result) => {}
            Message::SaveJSON => {
                if let Some(path) = &self.spc_file_path {
                    return Task::perform(
                        save_json(
                            path.file_stem().unwrap().to_str().unwrap().to_owned() + ".json",
                            self.create_json(),
                        ),
                        Message::JSONSaved,
                    );
                }
            }
            Message::JSONSaved(_result) => {}
            Message::MenuSelected => {}
            Message::EventOccurred(event) => match event {
                iced::event::Event::Window(event) => {
                    if let iced::window::Event::FileDropped(path) = event {
                        return Task::perform(load_file(path), Message::FileOpened);
                    }
                }
                iced::event::Event::Keyboard(iced::keyboard::Event::KeyReleased {
                    key: iced::keyboard::Key::Named(Named::F4),
                    ..
                }) => {
                    return Task::perform(async {}, move |_| Message::ReceivedPlayStopRequest);
                }
                iced::event::Event::Keyboard(iced::keyboard::Event::KeyReleased {
                    key: iced::keyboard::Key::Named(Named::F5),
                    ..
                }) => {
                    return Task::perform(async {}, move |_| Message::ReceivedPlayStartRequest);
                }
                _ => {}
            },
            Message::ReceivedSRCNPlayStartRequest(srn_no) => {
                if self.stream_is_playing.load(Ordering::Relaxed) {
                    // 再生中の場合は止める
                    self.stream_play_stop().expect("Failed to stop play");
                } else {
                    // 新規再生処理
                    if let Err(_) = self.srn_play_start(srn_no) {
                        eprintln!("[{}] Faild to start playback", SPC2MIDI2_TITLE_STR);
                    }
                }
            }
            Message::SRCNPlayLoopFlagToggled(flag) => {
                self.preview_loop.store(flag, Ordering::Relaxed);
            }
            Message::SRCNPlayVolumeChanged(volume) => {
                self.preview_volume.store(volume, Ordering::Relaxed);
            }
            Message::SRCNMIDIPreviewFlagToggled(flag) => {
                self.midi_preview.store(flag, Ordering::Relaxed);
            }
            Message::PreviewPlaybackSpeedChanged(speed) => {
                self.preview_playback_speed.store(speed, Ordering::Relaxed);
            }
            Message::ReceivedPlayStartRequest => {
                if self.stream_is_playing.load(Ordering::Relaxed) {
                    // 再生中の場合は一時停止
                    self.stream_play_pause().expect("Failed to stop play");
                } else if self.stream.is_some() {
                    // 一時停止中の場合は再生再開
                    self.stream_play_resume().expect("Failed to resume play");
                } else {
                    // 再生開始
                    if let Err(_) = self.play_start() {
                        eprintln!("[{}] Faild to start playback", SPC2MIDI2_TITLE_STR);
                    }
                }
            }
            Message::ReceivedPlayStopRequest => {
                // 再生中の場合は止める
                if self.stream_is_playing.load(Ordering::Relaxed) {
                    self.stream_play_stop().expect("Failed to stop play");
                }
                // DSPをリセット
                if let Some(spc_file) = &self.spc_file {
                    if let Some(pcm_spc_ref) = &self.pcm_spc {
                        let pcm_spc = pcm_spc_ref.clone();
                        let mut pcm_spc = pcm_spc.lock().unwrap();
                        pcm_spc.initialize(
                            &spc_file.header.spc_register,
                            &spc_file.ram,
                            &spc_file.dsp_register,
                        );
                    }
                    if let Some(midi_spc_ref) = &self.midi_spc {
                        let midi_spc = midi_spc_ref.clone();
                        let mut midi_spc = midi_spc.lock().unwrap();
                        midi_spc.initialize(
                            &spc_file.header.spc_register,
                            &spc_file.ram,
                            &spc_file.dsp_register,
                        );
                    }
                }
            }
            Message::SRCNChannelListFlagToggled(spc_ch, flag) => {
                if let Some(window) = self.windows.get_mut(&self.main_window_id) {
                    let main_win: &mut MainWindow =
                        window.as_mut().as_any_mut().downcast_mut().unwrap();
                    main_win.showing_channel_srn_list[spc_ch] = flag;
                }
            }
            Message::SPCMuteFlagToggled(flag) => {
                if let Some(pcm_spc_ref) = &self.pcm_spc {
                    let pcm_spc = pcm_spc_ref.clone();
                    let flags = self.channel_mute_flags.load(Ordering::Relaxed);
                    let mut spc = pcm_spc.lock().unwrap();
                    // 全チャンネルミュートorフラグを復帰
                    write_dsp_register(
                        &mut spc,
                        DSP_ADDRESS_CHANNEL_MUTE,
                        if flag { flags } else { 0xFF },
                    );
                    // フラグ書き換え
                    self.pcm_spc_on.clone().store(flag, Ordering::Relaxed);
                }
            }
            Message::MIDIMuteFlagToggled(flag) => {
                if let Some(midi_spc_ref) = &self.midi_spc {
                    let midi_spc = midi_spc_ref.clone();
                    let flags = self.channel_mute_flags.load(Ordering::Relaxed);
                    let mut spc = midi_spc.lock().unwrap();
                    // 全チャンネルミュートorフラグを復帰
                    write_dsp_register(
                        &mut spc,
                        DSP_ADDRESS_CHANNEL_MUTE,
                        if flag { flags } else { 0xFF },
                    );
                    // フラグ書き換え
                    self.midi_spc_on.clone().store(flag, Ordering::Relaxed);
                }
                // ミュートの時は音を止める
                if !flag {
                    self.stop_midi_all_notes();
                }
            }
            Message::SRCNMuteFlagToggled(srn_no, flag) => {
                if let Ok(mut params) = self.source_parameter.write() {
                    if let Some(param) = params.get_mut(&srn_no) {
                        param.mute = flag;
                        return Task::perform(async {}, move |_| {
                            Message::ReceivedSourceParameterUpdate
                        });
                    }
                }
            }
            Message::SoloSRCN(srn_no) => {
                if let Ok(mut params) = self.source_parameter.write() {
                    let mut already_solo = true;
                    // すでにソロ状態（1つのSRCNだけミュート解除されている）かチェック
                    for param in params.iter() {
                        if ((*param.0 == srn_no) && (param.1.mute))
                            || ((*param.0 != srn_no) && (!param.1.mute))
                        {
                            already_solo = false;
                            break;
                        }
                    }
                    // ミュートフラグ操作
                    for param in params.iter_mut() {
                        param.1.mute = if already_solo {
                            false
                        } else {
                            *param.0 != srn_no
                        };
                    }
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::ProgramSelected(srn_no, program, window_id) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    // 出力チャンネルを設定前がドラムであればSPCと同じに、設定後にドラムであれば9に
                    let prev_is_drum = (param.program.clone() as u8) >= 0x80;
                    let curr_is_drum = (program.clone() as u8) >= 0x80;
                    if prev_is_drum && !curr_is_drum {
                        for ch in 0..8 {
                            param.channel_routing[ch] = ch as u8;
                        }
                    } else if !prev_is_drum && curr_is_drum {
                        let drum_ch_list = self.get_drum_channels_list();
                        // 出力できるドラムチャンネルがない場合は変更しない
                        if drum_ch_list.len() == 0 {
                            return Task::none();
                        }
                        // 先頭のドラムチャンネルに割当
                        for ch in 0..8 {
                            param.channel_routing[ch] = drum_ch_list[0];
                        }
                    }
                    param.program = program.clone();
                }
                let mut tasks = vec![];
                // SRCNウィンドウからの呼び出しの場合
                if let Some(id) = window_id {
                    tasks.push(Task::perform(async {}, move |_| {
                        Message::ProgramSearchboxClosed(id)
                    }));
                    if self.midi_preview.load(Ordering::Relaxed) {
                        tasks.push(Task::perform(async {}, move |_| {
                            Message::ReceivedMIDIPreviewRequest(srn_no)
                        }));
                    }
                }
                tasks.push(Task::perform(async {}, move |_| {
                    Message::ReceivedSourceParameterUpdate
                }));
                return Task::batch(tasks);
            }
            Message::ProgramSearchboxInputed(window_id, query) => {
                if let Some(window) = self.windows.get_mut(&window_id) {
                    let srn_win: &mut SRCNWindow =
                        window.as_mut().as_any_mut().downcast_mut().unwrap();
                    srn_win.program_search_query = Some(query);
                }
            }
            Message::ProgramSearchboxClosed(window_id) => {
                if let Some(window) = self.windows.get_mut(&window_id) {
                    let srn_win: &mut SRCNWindow =
                        window.as_mut().as_any_mut().downcast_mut().unwrap();
                    srn_win.program_search_query = None;
                }
            }
            Message::CenterNoteIntChanged(srn_no, note) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.center_note = (param.center_note & 0x01FF) | ((note as u16) << 9);
                }
                let mut tasks = vec![];
                if self.midi_preview.load(Ordering::Relaxed) {
                    tasks.push(Task::perform(async {}, move |_| {
                        Message::ReceivedMIDIPreviewRequest(srn_no)
                    }));
                }
                tasks.push(Task::perform(async {}, move |_| {
                    Message::ReceivedSourceParameterUpdate
                }));
                return Task::batch(tasks);
            }
            Message::CenterNoteFractionChanged(srn_no, fraction) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    let clamped_fraction = f32::round(fraction * 512.0).clamp(0.0, 511.0) as u16;
                    param.center_note = (param.center_note & 0xFE00) | clamped_fraction;
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::NoteOnVelocityChanged(srn_no, velocity) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.noteon_velocity = velocity;
                }
                let mut tasks = vec![];
                if self.midi_preview.load(Ordering::Relaxed) {
                    tasks.push(Task::perform(async {}, move |_| {
                        Message::ReceivedMIDIPreviewRequest(srn_no)
                    }));
                }
                tasks.push(Task::perform(async {}, move |_| {
                    Message::ReceivedSourceParameterUpdate
                }));
                return Task::batch(tasks);
            }
            Message::PitchBendWidthChanged(srn_no, width) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.pitch_bend_width = width;
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::EnablePitchBendFlagToggled(srn_no, flag) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.enable_pitch_bend = flag;
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::AutoPanFlagToggled(srn_no, flag) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.auto_pan = flag;
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::FixedPanChanged(srn_no, pan) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.fixed_pan = pan;
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::AutoVolumeFlagToggled(srn_no, flag) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.auto_volume = flag;
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::FixedVolumeChanged(srn_no, volume) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.fixed_volume = volume;
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::ChannelRoutingMuteChanged(srn_no, channel, flag) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.channel_mute[channel as usize] = flag;
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::ChannelRoutingChanged(srn_no, src_ch, dst_ch) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.channel_routing[src_ch as usize] = dst_ch;
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::ChannelRoutingReseted(srn_no) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    let drum_channels = self.get_drum_channels_list();
                    for ch in 0..8 {
                        param.channel_routing[ch] = if (param.program.clone() as u8) >= 0x80 {
                            // ドラムチャンネル先頭に設定
                            drum_channels[0]
                        } else {
                            ch as u8
                        };
                    }
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::InstrumentNameChanged(srn_no, name) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.instrument_name = name;
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::EnvelopeAsExpressionFlagToggled(srn_no, flag) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.envelope_as_expression = flag;
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::EchoAsReverbFlagToggled(srn_no, flag) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.echo_as_reverb_send = flag;
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::FixedReverbSendChanged(srn_no, send) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.fixed_reverb_send = send;
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::ChorusSendChanged(srn_no, send) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.chorus_send = send;
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::UpdateParameterAfterNoteOnFlagToggled(srn_no, flag) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.update_parameter_after_noteon = flag;
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::RetriggerNoteOnExceedPitchBendWidthFlagToggled(srn_no, flag) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    param.retrigger_noteon_on_exceed_pitch_bend_width = flag;
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::SRCNCenterNoteOctaveUpClicked(srn_no) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    let note = param.center_note as u32 + OCTAVE_NOTE as u32;
                    if note <= u16::MAX as u32 {
                        param.center_note += OCTAVE_NOTE;
                        let mut tasks = vec![];
                        if self.midi_preview.load(Ordering::Relaxed) {
                            tasks.push(Task::perform(async {}, move |_| {
                                Message::ReceivedMIDIPreviewRequest(srn_no)
                            }));
                        }
                        tasks.push(Task::perform(async {}, move |_| {
                            Message::ReceivedSourceParameterUpdate
                        }));
                        return Task::batch(tasks);
                    }
                }
            }
            Message::SRCNCenterNoteOctaveDownClicked(srn_no) => {
                let mut params = self.source_parameter.write().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    if param.center_note >= OCTAVE_NOTE {
                        param.center_note -= OCTAVE_NOTE;
                        let mut tasks = vec![];
                        if self.midi_preview.load(Ordering::Relaxed) {
                            tasks.push(Task::perform(async {}, move |_| {
                                Message::ReceivedMIDIPreviewRequest(srn_no)
                            }));
                        }
                        tasks.push(Task::perform(async {}, move |_| {
                            Message::ReceivedSourceParameterUpdate
                        }));
                        return Task::batch(tasks);
                    }
                }
            }
            Message::SRCNNoteEstimationClicked(srn_no) => {
                let mut params = self.source_parameter.write().unwrap();
                let infos = self.source_infos.read().unwrap();
                if let Some(param) = params.get_mut(&srn_no) {
                    if let Some(info) = infos.get(&srn_no) {
                        let (_, center_note) = estimate_drum_and_note(&info);
                        param.center_note = f32::round(center_note * 512.0) as u16;
                        return Task::perform(async {}, move |_| {
                            Message::ReceivedSourceParameterUpdate
                        });
                    }
                }
            }
            Message::ReceivedSourceParameterUpdate => {
                self.apply_source_parameter();
            }
            Message::ReceivedMIDIPreviewRequest(srn_no) => {
                if self.stream_is_playing.load(Ordering::Relaxed) {
                    // 再生中の場合は止める
                    self.stream_play_stop().expect("Failed to stop play");
                } else {
                    self.preview_midi_sound(srn_no);
                }
            }
            Message::AudioOutputDeviceSelected(device_name) => {
                let mut audio_out_device_name = self.audio_out_device_name.write().unwrap();
                *audio_out_device_name = Some(device_name.clone());
                // オーディオ出力デバイスを再構築
                let devices = cpal::default_host()
                    .devices()
                    .expect("Failed to get devices");
                if let Some(device) = devices
                    .filter(|d| d.supports_output())
                    .find(|d| device_name.starts_with(d.description().unwrap().name()))
                {
                    if let Ok(config) = device.default_output_config() {
                        self.stream_device = Some(device);
                        self.stream_config = Some(config.into());
                    } else {
                        self.stream_device = None;
                        self.stream_config = None;
                    }
                } else {
                    self.stream_device = None;
                    self.stream_config = None;
                }
            }
            Message::MIDIOutputPortSelected(port_name) => {
                let mut midi_out_port_name = self.midi_out_port_name.write().unwrap();
                *midi_out_port_name = Some(port_name.clone());
                // MIDI出力ポートを再接続
                let midi_out = MidiOutput::new(SPC2MIDI2_TITLE_STR).unwrap();
                let ports = midi_out.ports();
                // 選択したポート名を探す
                let mut i = 0;
                while i < ports.len() {
                    if port_name.clone() == midi_out.port_name(&ports[i]).unwrap() {
                        break;
                    }
                    i += 1;
                }
                // ポート出力作成
                self.midi_out_conn = if i < ports.len() {
                    match midi_out.connect(&ports[i], SPC2MIDI2_TITLE_STR) {
                        Ok(conn) => Some(Arc::new(Mutex::new(conn))),
                        Err(_) => None,
                    }
                } else {
                    None
                };
            }
            Message::MIDIOutputTicksPerQuarterChanged(ticks) => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    config.ticks_per_quarter = ticks;
                }
            }
            Message::MIDIVolumeCurveChanged(curve) => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    config.volume_curve = curve;
                    // 再生にかかわることなのでパラメータ反映
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::MIDISystemChanged(system) => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    // ドラムチャンネルに互換がないときは変更しない
                    match system {
                        MIDISystem::NONE | MIDISystem::GMLevel1 | MIDISystem::GMLevel2 => {
                            for ch in 0..16 {
                                if (ch != 9 && config.part_mode[ch].is_drum_part())
                                    || (ch == 9 && !config.part_mode[ch].is_drum_part())
                                {
                                    return Task::none();
                                }
                            }
                        }
                        MIDISystem::GS | MIDISystem::XG => {}
                    }
                    // パートモードの変換
                    match (config.midi_system.clone(), system.clone()) {
                        // GM -> GS
                        (MIDISystem::NONE, MIDISystem::GS)
                        | (MIDISystem::GMLevel1, MIDISystem::GS)
                        | (MIDISystem::GMLevel2, MIDISystem::GS) => {
                            for ch in 0..16 {
                                config.part_mode[ch] = MIDIPartMode::GS(GSPartMode::Normal);
                            }
                            config.part_mode[9] = MIDIPartMode::GS(GSPartMode::RhythmMAP1);
                        }
                        // GS -> GM, XG -> GM
                        (MIDISystem::GS, MIDISystem::NONE)
                        | (MIDISystem::GS, MIDISystem::GMLevel1)
                        | (MIDISystem::GS, MIDISystem::GMLevel2)
                        | (MIDISystem::XG, MIDISystem::NONE)
                        | (MIDISystem::XG, MIDISystem::GMLevel1)
                        | (MIDISystem::XG, MIDISystem::GMLevel2) => {
                            for ch in 0..16 {
                                config.part_mode[ch] = MIDIPartMode::GM(GMPartMode::Normal);
                            }
                            config.part_mode[9] = MIDIPartMode::GM(GMPartMode::Drum);
                        }
                        // GM -> XG
                        (MIDISystem::NONE, MIDISystem::XG)
                        | (MIDISystem::GMLevel1, MIDISystem::XG)
                        | (MIDISystem::GMLevel2, MIDISystem::XG) => {
                            for ch in 0..16 {
                                config.part_mode[ch] = MIDIPartMode::XG(XGPartMode::Normal);
                            }
                            config.part_mode[9] = MIDIPartMode::XG(XGPartMode::DrumSetup1);
                        }
                        // XG -> GS
                        (MIDISystem::XG, MIDISystem::GS) => {
                            for ch in 0..16 {
                                config.part_mode[ch] = match config.part_mode[ch] {
                                    MIDIPartMode::XG(XGPartMode::Normal) => {
                                        MIDIPartMode::GS(GSPartMode::Normal)
                                    }
                                    MIDIPartMode::XG(XGPartMode::DrumSetup1) => {
                                        MIDIPartMode::GS(GSPartMode::RhythmMAP1)
                                    }
                                    MIDIPartMode::XG(XGPartMode::DrumSetup2) => {
                                        MIDIPartMode::GS(GSPartMode::RhythmMAP2)
                                    }
                                    _ => unreachable!("Invalid mode!"),
                                };
                            }
                        }
                        // GS -> XG
                        (MIDISystem::GS, MIDISystem::XG) => {
                            for ch in 0..16 {
                                config.part_mode[ch] = match config.part_mode[ch] {
                                    MIDIPartMode::GS(GSPartMode::Normal) => {
                                        MIDIPartMode::XG(XGPartMode::Normal)
                                    }
                                    MIDIPartMode::GS(GSPartMode::RhythmMAP1) => {
                                        MIDIPartMode::XG(XGPartMode::DrumSetup1)
                                    }
                                    MIDIPartMode::GS(GSPartMode::RhythmMAP2) => {
                                        MIDIPartMode::XG(XGPartMode::DrumSetup2)
                                    }
                                    _ => unreachable!("Invalid mode!"),
                                };
                            }
                        }
                        _ => {}
                    }
                    config.midi_system = system;
                    // プレビュー向けにシステムを切り替え、チャンネル（パート）モードを更新
                    self.send_midi_system_sysex_message(&config);
                    self.send_channel_mode_sysex_message(&config);
                }
            }
            Message::MIDIOutputUpdatePeriodChanged(period) => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    config.playback_parameter_update_period = period;
                    // 再生にかかわることなのでパラメータ反映
                    return Task::perform(async {}, move |_| {
                        Message::ReceivedSourceParameterUpdate
                    });
                }
            }
            Message::MIDIOutputDurationChanged(duration) => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    config.output_duration_msec = duration;
                }
            }
            Message::MIDIOutputSPC700ClockUpFactorChanged(factor) => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    config.spc_clockup_factor = factor;
                }
            }
            Message::MIDIOutputSplitDrumIntoSeparateTracksChanged(flag) => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    config.split_drum_into_separate_tracks = flag;
                }
            }
            Message::MIDIOutputTrimLeadingNonEventsPeriodChanged(flag) => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    config.trim_leading_nonevents_period = flag;
                }
            }
            Message::MIDIPartModeChanged(ch, mode) => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    // 編集しようとしているチャンネルに出力しているチャンネルがあり、リズムとドラムに変化するときは編集しない
                    if let Ok(params) = self.source_parameter.read() {
                        for (srcn, param) in params.iter() {
                            if param.channel_routing.to_vec().contains(&ch)
                                && mode.is_drum_part()
                                    != config.part_mode[ch as usize].is_drum_part()
                            {
                                eprintln!("Failed to edit drum channel {}; SRCN {} contains MIDI channel output", ch, srcn);
                                return Task::none();
                            }
                        }
                    }
                    // システムとチャンネル（パート）モードのチェック
                    match mode {
                        MIDIPartMode::GM(..) => {
                            assert!(
                                (config.midi_system == MIDISystem::NONE)
                                    || (config.midi_system == MIDISystem::GMLevel1)
                                    || (config.midi_system == MIDISystem::GMLevel2)
                            );
                            if (ch == 9 && mode != MIDIPartMode::GM(GMPartMode::Drum))
                                || (ch != 9 && mode != MIDIPartMode::GM(GMPartMode::Normal))
                            {
                                eprintln!(
                                    "Failed to edit drum channel {}; cannot edit GM drum setting",
                                    ch
                                );
                                return Task::none();
                            }
                        }
                        MIDIPartMode::GS(..) => assert_eq!(MIDISystem::GS, config.midi_system),
                        MIDIPartMode::XG(..) => assert_eq!(MIDISystem::XG, config.midi_system),
                    }
                    config.part_mode[ch as usize] = mode;
                    // チャンネルの変更をMIDIデバイスに反映
                    self.send_channel_mode_sysex_message(&config);
                }
            }
            Message::MuteChannel(ch, flag) => {
                if let (Some(pcm_spc_ref), Some(midi_spc_ref)) = (&self.pcm_spc, &self.midi_spc) {
                    let (pcm_spc, midi_spc) = (pcm_spc_ref.clone(), midi_spc_ref.clone());
                    let flags = self.channel_mute_flags.load(Ordering::Relaxed);
                    let new_flags = if flag {
                        flags | (1 << ch)
                    } else {
                        flags & !(1 << ch)
                    };
                    let midi_on = self.midi_spc_on.load(Ordering::Relaxed);
                    let mut midi_spc = midi_spc.lock().unwrap();
                    write_dsp_register(
                        &mut midi_spc,
                        DSP_ADDRESS_CHANNEL_MUTE,
                        if midi_on { new_flags } else { 0xFF },
                    );
                    let pcm_on = self.pcm_spc_on.load(Ordering::Relaxed);
                    let mut pcm_spc = pcm_spc.lock().unwrap();
                    write_dsp_register(
                        &mut pcm_spc,
                        DSP_ADDRESS_CHANNEL_MUTE,
                        if pcm_on { new_flags } else { 0xFF },
                    );
                    self.channel_mute_flags.store(new_flags, Ordering::Relaxed);
                    if flag {
                        // ミュートの場合は音を止める
                        self.stop_midi_channel_sound(ch);
                    }
                }
            }
            Message::SoloChannel(ch) => {
                if let (Some(pcm_spc_ref), Some(midi_spc_ref)) = (&self.pcm_spc, &self.midi_spc) {
                    let (pcm_spc, midi_spc) = (pcm_spc_ref.clone(), midi_spc_ref.clone());
                    // 指定チャンネル以外をミュート
                    let solo_flags = !(1 << ch);
                    let new_flags = if solo_flags != self.channel_mute_flags.load(Ordering::Relaxed)
                    {
                        solo_flags
                    } else {
                        // Soloの状態でもう一度同じチャンネルのSoloが押されたときは
                        // 全チャンネルのミュートを解除
                        0x00
                    };
                    let pcm_on = self.pcm_spc_on.load(Ordering::Relaxed);
                    let mut pcm_spc = pcm_spc.lock().unwrap();
                    write_dsp_register(
                        &mut pcm_spc,
                        DSP_ADDRESS_CHANNEL_MUTE,
                        if pcm_on { new_flags } else { 0xFF },
                    );
                    let midi_on = self.midi_spc_on.load(Ordering::Relaxed);
                    let mut midi_spc = midi_spc.lock().unwrap();
                    write_dsp_register(
                        &mut midi_spc,
                        DSP_ADDRESS_CHANNEL_MUTE,
                        if midi_on { new_flags } else { 0xFF },
                    );
                    // ミュートの場合は音を止める
                    if new_flags != 0 {
                        for mute_ch in 0..8 {
                            if mute_ch != ch {
                                self.stop_midi_channel_sound(mute_ch);
                            }
                        }
                    }
                    self.channel_mute_flags.store(new_flags, Ordering::Relaxed);
                }
            }
            Message::ReceivedBPMAnalyzeRequest => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    if let Some(spc_file) = &self.spc_file {
                        let channel_mute_flags = self.channel_mute_flags.load(Ordering::Relaxed);
                        let analyze_duration_nanosec =
                            (spc_file.header.duration as u64) * 1_000_000_000;
                        let mut new_bpms = vec![];
                        for (i, (begin_nanosec, _)) in config.beats_per_minutes.iter().enumerate() {
                            // 現在のテンポ区間での経過時間 or 終了時刻
                            let end_nanosec = config
                                .beats_per_minutes
                                .get(i + 1)
                                .map_or(analyze_duration_nanosec, |(t, _)| {
                                    (*t).min(analyze_duration_nanosec)
                                });
                            let bpm = Self::estimate_bpm(
                                (*begin_nanosec as f64) / 1e9,
                                (end_nanosec - *begin_nanosec) as f64 / 1e9,
                                channel_mute_flags,
                                &spc_file.header.spc_register,
                                &spc_file.ram,
                                &spc_file.dsp_register,
                            );
                            new_bpms.push((*begin_nanosec, bpm));
                        }
                        config.beats_per_minutes = new_bpms;
                    }
                }
            }
            Message::ReceivedBPMChangePointAnalyzeRequest => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    if let Some(spc_file) = &self.spc_file {
                        let channel_mute_flags = self.channel_mute_flags.load(Ordering::Relaxed);
                        config.beats_per_minutes = Self::estimate_bpm_change_points(
                            0.0,
                            spc_file.header.duration as f64,
                            channel_mute_flags,
                            &spc_file.header.spc_register,
                            &spc_file.ram,
                            &spc_file.dsp_register,
                        );
                        // 分析した区間で再度BPM計測
                        return Task::perform(async {}, move |_| {
                            Message::ReceivedBPMAnalyzeRequest
                        });
                    }
                }
            }
            Message::BPMChangedInList(index, bpm) => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    config.beats_per_minutes[index].1 = Self::round_bpm(bpm);
                }
            }
            Message::BPMBeginTimeChangedInList(index, nanosec) => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    let bpms = &config.beats_per_minutes;
                    // 開始時刻が昇順になっているかチェック
                    let prev_time = if index == 0 { 0 } else { bpms[index - 1].0 };
                    let next_time = if index == (bpms.len() - 1) {
                        (config.output_duration_msec as f64 * 1e6).round() as u64
                    } else {
                        bpms[index + 1].0
                    };
                    if bpms.len() > 1 && ((nanosec >= prev_time) && (nanosec <= next_time)) {
                        config.beats_per_minutes[index].0 = nanosec;
                    }
                }
            }
            Message::InsertNewBPMAddToList(index) => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    // 挿入元と同じ設定を利用
                    let new_entry = config.beats_per_minutes[index].clone();
                    config.beats_per_minutes.insert(index, new_entry);
                }
            }
            Message::RemoveBPMFromList(index) => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    // 先頭は消さない
                    if index > 0 && config.beats_per_minutes.len() > 1 {
                        config.beats_per_minutes.remove(index);
                    }
                }
            }
            Message::ReceivedBPMDoubleButtonClickedInList(index) => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    let bpm = config.beats_per_minutes[index].1 * 2.0;
                    if bpm <= MAX_BEATS_PER_MINUTE as f32 {
                        config.beats_per_minutes[index].1 = bpm;
                    }
                }
            }
            Message::ReceivedBPMHalfButtonClickedInList(index) => {
                if let Ok(mut config) = self.midi_output_configure.write() {
                    let bpm = config.beats_per_minutes[index].1 / 2.0;
                    if bpm >= MIN_BEATS_PER_MINUTE as f32 {
                        config.beats_per_minutes[index].1 = bpm;
                    }
                }
            }
            Message::ReceivedSRCNReanalyzeRequest => {
                let output_duration = {
                    let config = self.midi_output_configure.read().unwrap();
                    (config.output_duration_msec as f32 / 1000.0).round() as u32
                };
                if let Some(spc_file) = &self.spc_file {
                    let spc_file = Box::new(spc_file.clone());
                    self.analyze_sources(
                        output_duration,
                        &spc_file.header.spc_register,
                        &spc_file.ram,
                        &spc_file.dsp_register,
                    );
                }
            }
            Message::DisplaySourceIDTypeChanged(new_id_type) => {
                if let Ok(mut id_type) = self.display_source_id_type.write() {
                    *id_type = new_id_type;
                }
            }
            Message::DisplayNoteTypeChanged(new_note_type) => {
                if let Ok(mut note_type) = self.display_note_type.write() {
                    *note_type = new_note_type;
                    if let Some(window) = self.windows.get_mut(&self.main_window_id) {
                        let main_win: &mut MainWindow =
                            window.as_mut().as_any_mut().downcast_mut().unwrap();
                        main_win.set_noteindicator_formatter(&note_type);
                    }
                }
            }
            Message::AudioLatencyMsecChanged(msec) => {
                self.audio_output_latency_msec
                    .store(msec, Ordering::Relaxed);
            }
            Message::SPCLoadAutoDrumDetectionChanged(flag) => {
                if let Ok(mut load_config) = self.spc_load_config.write() {
                    load_config.auto_drum_detection = flag;
                }
            }
            Message::SPCLoadEnablePitchBendForDrumChanged(flag) => {
                if let Ok(mut load_config) = self.spc_load_config.write() {
                    load_config.enable_pitch_bend_for_drum = flag;
                }
            }
            Message::SPCLoadAutoPitchBendRangeDetectionChanged(flag) => {
                if let Ok(mut load_config) = self.spc_load_config.write() {
                    load_config.auto_pitch_bend_range_detection = flag;
                }
            }
            Message::SPCLoadFixedPitchBendWidthChanged(width) => {
                if let Ok(mut load_config) = self.spc_load_config.write() {
                    load_config.fixed_pitch_bend_width = width;
                }
            }
            Message::SPCLoadPreserveSourceParameterChanged(flag) => {
                if let Ok(mut load_config) = self.spc_load_config.write() {
                    load_config.preserve_source_parameter = flag;
                }
            }
            Message::Tick => {
                // 再生情報取得
                if let Some(midi_spc_ref) = &self.midi_spc {
                    let midi_spc = midi_spc_ref.clone();
                    let mut spc = midi_spc.lock().unwrap();
                    let mut status = self.playback_status.write().unwrap();
                    *status = read_playback_status(&mut spc);
                }

                // 再生情報更新
                if let Some(window) = self.windows.get_mut(&self.main_window_id) {
                    let status = self.playback_status.read().unwrap();
                    let params = self.source_parameter.read().unwrap();
                    let main_win: &mut MainWindow =
                        window.as_mut().as_any_mut().downcast_mut().unwrap();
                    let midi_output_bytes = self.midi_output_bytes.load(Ordering::Relaxed);
                    let playback_time =
                        self.spc_32k_ticks.load(Ordering::Relaxed) as f32 / 32_000.0;
                    main_win.playback_time_sec = playback_time;
                    main_win.midi_bit_rate = if playback_time > 0.0 {
                        (midi_output_bytes as f32 * 10.0) / playback_time // スタート・ストップビットの2bitを加えて1バイト当たり10bit送るとする
                    } else {
                        0.0
                    };
                    for ch in 0..8 {
                        main_win.expression_indicator[ch].value = status.envelope[ch] as f32;
                        main_win.pitch_indicator[ch].value = if status.pitch[ch] > 0 {
                            if let Some(param) = params.get(&status.srn_no[ch]) {
                                let center_note = param.center_note as f32 / 512.0;
                                center_note + 12.0 * (f32::log2(status.pitch[ch] as f32) - 12.0)
                            } else {
                                -1.0
                            }
                        } else {
                            -1.0
                        };
                        main_win.volume_indicator[ch][0].value = status.volume[ch][0] as f32;
                        main_win.volume_indicator[ch][1].value = status.volume[ch][1] as f32;
                    }
                }
            }
        }
        Task::none()
    }

    pub fn view(&self, id: window::Id) -> iced::Element<'_, Message> {
        if let Some(window) = self.windows.get(&id) {
            center(window.view()).into()
        } else {
            space().into()
        }
    }

    pub fn theme(&self, _: window::Id) -> Theme {
        self.theme.clone()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        if self.stream_is_playing.load(Ordering::Relaxed) {
            Subscription::batch(vec![
                iced::time::every(iced::time::Duration::from_millis(10)).map(|_| Message::Tick),
                window::close_events().map(Message::WindowClosed),
                event::listen().map(Message::EventOccurred),
            ])
        } else {
            Subscription::batch(vec![
                window::close_events().map(Message::WindowClosed),
                event::listen().map(Message::EventOccurred),
            ])
        }
    }

    /// BPMを最小解像度の倍数に丸め込む
    fn round_bpm(bpm: f32) -> f32 {
        (bpm / BPM_RESOLUTION).round() * BPM_RESOLUTION
    }

    /// BPM（テンポ）推定用のオンセット信号を作成
    fn create_onset_signal(
        analyze_begin_sec: f64,
        analyze_duration_sec: f64,
        channel_mute_flags: u8,
        register: &SPCRegister,
        ram: &[u8],
        dsp_register: &[u8; 128],
    ) -> Vec<f32> {
        let analyze_begin_64khz_ticks = (analyze_begin_sec * 64000.0).round() as u32;
        let analyze_duration_64khz_ticks = (analyze_duration_sec * 64000.0).round() as u32;

        let mut midispc: Box<spc700::spc::SPC<spc700::mididsp::MIDIDSP>> = Box::new({
            let mut spc = SPC::new();
            spc.initialize(&register, ram, dsp_register);
            spc
        });
        let mut cycle_count = 0;
        let mut tick64khz_count = 0;

        // 解析区間が始まるまでSPCを空回し
        while tick64khz_count < analyze_begin_64khz_ticks {
            // 64kHzティック処理
            execute_spc_until_next_clock(&mut midispc, &mut cycle_count, CLOCK_TICK_CYCLE_64KHZ);
            // ティック
            midispc.clock_tick_64k_hz();
            if tick64khz_count % 2 == 0 {
                midispc.clock_tick_dsp();
            }
            tick64khz_count += 1;
        }

        let mut onset_signal = vec![];
        tick64khz_count = 0;
        while tick64khz_count < analyze_duration_64khz_ticks {
            // 64kHzティック処理
            execute_spc_until_next_clock(&mut midispc, &mut cycle_count, CLOCK_TICK_CYCLE_64KHZ);
            // ノートオンされていた音のボリュームの和をオンセット信号とする
            let noteon = read_dsp_register(&mut midispc, DSP_ADDRESS_NOTEON);
            let mut onset = 0.0;
            for ch in 0..8 {
                if ((channel_mute_flags >> ch) & 0x1) == 0 && ((noteon >> ch) & 0x1) != 0 {
                    let lvol =
                        read_dsp_register(&mut midispc, (ch << 4) | DSP_ADDRESS_V0VOLL) as f32;
                    let rvol =
                        read_dsp_register(&mut midispc, (ch << 4) | DSP_ADDRESS_V0VOLR) as f32;
                    onset += lvol.abs() + rvol.abs();
                }
            }
            onset_signal.push(onset);
            // ティック
            midispc.clock_tick_64k_hz();
            if tick64khz_count % 2 == 0 {
                midispc.clock_tick_dsp();
            }
            tick64khz_count += 1;
        }

        onset_signal
    }

    /// BPM（テンポ）推定
    fn estimate_bpm(
        analyze_begin_sec: f64,
        analyze_duration_sec: f64,
        channel_mute_flags: u8,
        register: &SPCRegister,
        ram: &[u8],
        dsp_register: &[u8; 128],
    ) -> f32 {
        let onset_signal = Self::create_onset_signal(
            analyze_begin_sec,
            analyze_duration_sec,
            channel_mute_flags,
            register,
            ram,
            dsp_register,
        );
        Self::round_bpm(estimate_bpm(&onset_signal, 64_000.0))
    }

    /// BPMの変化点検出
    fn estimate_bpm_change_points(
        analyze_begin_sec: f64,
        analyze_duration_sec: f64,
        channel_mute_flags: u8,
        register: &SPCRegister,
        ram: &[u8],
        dsp_register: &[u8; 128],
    ) -> Vec<(u64, f32)> {
        let onset_signal = Self::create_onset_signal(
            analyze_begin_sec,
            analyze_duration_sec,
            channel_mute_flags,
            register,
            ram,
            dsp_register,
        );
        let change_points = estimate_bpm_change_points(&onset_signal, 64_000.0);
        // 秒をナノ秒単位に直す
        change_points
            .iter()
            .map(|(t, b)| (((*t as f64) * 1e9).round() as u64, *b))
            .collect()
    }

    /// 音源ソースの解析
    fn analyze_sources(
        &mut self,
        analyze_duration_sec: u32,
        register: &SPCRegister,
        ram: &[u8],
        dsp_register: &[u8; 128],
    ) {
        let analyze_duration_64khz_ticks = analyze_duration_sec * 64000;

        // ピッチ・ピッチ基準値から音程の差を計算
        fn pitch_to_semitone_width(pitch: u16, pitch_base: u16) -> f32 {
            (((pitch as f32) / (pitch_base as f32)).log2() * 12.0).abs()
        }

        // SPCロード設定
        let spc_load_config = self
            .spc_load_config
            .read()
            .expect("Failed to read spc load configure");

        let mut infos = self.source_infos.write().unwrap();
        let mut params = self.source_parameter.write().unwrap();

        // 一定期間シミュレートし、サンプルソース番号とそれに紐づく開始アドレスとキーオンされたチャンネルを取得
        let mut midispc: Box<spc700::spc::SPC<spc700::mididsp::MIDIDSP>> = Box::new({
            let mut spc = SPC::new();
            spc.initialize(&register, ram, dsp_register);
            spc
        });
        let mut cycle_count = 0;
        let mut tick64khz_count = 0;
        let mut start_address_map = BTreeMap::new();
        let mut using_channel_map = BTreeMap::new();
        let mut pitch_sequence_map: BTreeMap<u8, Vec<u16>> = BTreeMap::new();
        let mut pitch_bend_width_map: BTreeMap<u8, u8> = BTreeMap::new();
        let mut keyon_pitch = [0u16; 8];
        while tick64khz_count < analyze_duration_64khz_ticks {
            // キーオンが打たれていた時のサンプル番号・チャンネル使用状況・ピッチを取得
            // DSPを動かすとキーオンフラグが落ちることがあるので64kHzティック前に調べる
            execute_spc_until_next_clock(&mut midispc, &mut cycle_count, CLOCK_TICK_CYCLE_64KHZ);
            let keyon = read_dsp_register(&mut midispc, DSP_ADDRESS_KON);
            let keyoff = read_dsp_register(&mut midispc, DSP_ADDRESS_KOFF);
            for ch in 0..8 {
                let pitch = ((read_dsp_register(&mut midispc, (ch << 4) | DSP_ADDRESS_V0PITCHH)
                    as u16)
                    << 8)
                    | (read_dsp_register(&mut midispc, (ch << 4) | DSP_ADDRESS_V0PITCHL) as u16);
                let sample_source = read_dsp_register(&mut midispc, (ch << 4) | DSP_ADDRESS_V0SRCN);
                let brr_dir_base_address =
                    (read_dsp_register(&mut midispc, DSP_ADDRESS_DIR) as u16) << 8;
                if (keyon >> ch) & 1 != 0 {
                    let dir_address = (brr_dir_base_address + 4 * (sample_source as u16)) as usize;
                    start_address_map.insert(sample_source, dir_address);
                    using_channel_map
                        .entry(sample_source)
                        .and_modify(|keyon_ch| *keyon_ch |= 1 << ch)
                        .or_insert(1 << ch);
                    pitch_sequence_map
                        .entry(sample_source)
                        .or_default()
                        .push(pitch);
                    keyon_pitch[ch as usize] = pitch;
                }
                if ((keyoff >> ch) & 1) != 0 {
                    keyon_pitch[ch as usize] = 0;
                }
                // ピッチベンド幅の更新
                let pitch_base = keyon_pitch[ch as usize];
                if pitch_base > 0 {
                    let mut width = pitch_to_semitone_width(pitch, pitch_base).ceil() as u8;
                    // 範囲クリップ
                    width = width.min(48);
                    if let Some(w) = pitch_bend_width_map.get_mut(&sample_source) {
                        *w = *w.max(&mut width);
                    } else {
                        pitch_bend_width_map.insert(sample_source, width);
                    }
                }
            }
            // 64kHzティック処理
            midispc.clock_tick_64k_hz();
            if tick64khz_count % 2 == 0 {
                midispc.clock_tick_dsp();
            }
            tick64khz_count += 1;
        }

        // BPM（テンポ）推定
        {
            let channel_mute_flags = self.channel_mute_flags.load(Ordering::Relaxed);
            let analyze_duration_nanosec = (analyze_duration_sec as u64) * 1_000_000_000;
            let mut config = self.midi_output_configure.write().unwrap();
            let mut new_bpms = vec![];
            for (i, (begin_nanosec, _)) in config.beats_per_minutes.iter().enumerate() {
                // 現在のテンポ区間での経過時間 or 終了時刻
                let end_nanosec = config
                    .beats_per_minutes
                    .get(i + 1)
                    .map_or(analyze_duration_nanosec, |(t, _)| {
                        (*t).min(analyze_duration_nanosec)
                    });
                let bpm = Self::estimate_bpm(
                    (*begin_nanosec as f64) / 1e9,
                    (end_nanosec - *begin_nanosec) as f64 / 1e9,
                    channel_mute_flags,
                    register,
                    ram,
                    dsp_register,
                );
                new_bpms.push((*begin_nanosec, Self::round_bpm(bpm)));
            }
            config.beats_per_minutes = new_bpms;
        }

        // 波形情報の読み込み
        for (srn, dir_address) in start_address_map.iter() {
            let mut decoder = Decoder::new();
            let mut signal = Vec::new();
            let mut end_count = 0;
            let mut end_passed = false;
            decoder.keyon(&midispc.ram, *dir_address);
            // 原音ピッチで終端までデコード
            loop {
                let pcm = decoder.process(&midispc.ram, 0x1000) as f32;
                signal.push(pcm * PCM_NORMALIZE_CONST);
                // ENDフラグ通過を検知
                if decoder.end {
                    // ループフラグが立っていない波形はここで終わり
                    if !decoder.loop_flag {
                        break;
                    }
                    end_passed = true;
                }
                // ENDフラグが立ったらEDNフラグ内のブロックが終わるまでデコード
                // ENDフラグは、終端ブロックの1つ前のサンプルをデコードした時に立つため、17回カウント
                if end_passed {
                    end_count += 1;
                    if end_count >= 17 {
                        break;
                    }
                }
            }
            // データ追記
            let start_address = (midispc.read_ram_u8(*dir_address + 0) as usize)
                | ((midispc.read_ram_u8(*dir_address + 1) as usize) << 8);
            let loop_address = (midispc.read_ram_u8(*dir_address + 2) as usize)
                | ((midispc.read_ram_u8(*dir_address + 3) as usize) << 8);
            let using_channel_flags = using_channel_map.get(srn).unwrap();
            let using_channel: [bool; 8] = (0..8)
                .into_iter()
                .map(|ch| ((using_channel_flags >> ch) & 1) != 0)
                .collect::<Vec<bool>>()
                .try_into()
                .unwrap();
            let source_info = SourceInformation {
                signal: signal.clone(),
                power_spectrum: compute_power_spectrum(&signal),
                dir_address: *dir_address as usize,
                start_address: start_address,
                end_address: start_address + (signal.len() * 9) / 16,
                loop_start_sample: ((loop_address - start_address) * 16) / 9,
                using_channel: using_channel,
                pitch_sequence: pitch_sequence_map.get(srn).unwrap().clone(),
            };
            infos.insert(*srn, source_info.clone());
            // ドラム音とピッチの推定
            let (is_drum, center_note) = estimate_drum_and_note(&source_info);
            // ドラム音はドラムチャンネルがあることを要求
            // ドラムチャンネルをなくした状態で読む場合があるため
            let drum_channels_list = self.get_drum_channels_list();
            // ドラム判定
            let is_drum = if spc_load_config.auto_drum_detection {
                is_drum & (drum_channels_list.len() > 0)
            } else {
                false
            };
            // ピッチベンド幅
            let pitch_bend_width = if spc_load_config.auto_pitch_bend_range_detection {
                *pitch_bend_width_map
                    .get(srn)
                    .expect("Failed to find source")
            } else {
                spc_load_config.fixed_pitch_bend_width
            };
            // ピッチベンドを有効にするか
            let enable_pitch_bend =
                (pitch_bend_width > 0) && (spc_load_config.enable_pitch_bend_for_drum || !is_drum);
            let new_param = SourceParameter {
                mute: false,
                program: if is_drum {
                    Program::AcousticBassDrum
                } else {
                    Program::AcousticGrand
                },
                center_note: f32::round(center_note * 512.0) as u16,
                noteon_velocity: 100,
                pitch_bend_width: pitch_bend_width.max(1),
                envelope_as_expression: false,
                auto_pan: true,
                fixed_pan: 64,
                auto_volume: true,
                fixed_volume: 100,
                fixed_reverb_send: 0,
                chorus_send: 0,
                enable_pitch_bend: enable_pitch_bend,
                echo_as_reverb_send: false,
                update_parameter_after_noteon: true,
                retrigger_noteon_on_exceed_pitch_bend_width: true,
                channel_routing: if is_drum {
                    [drum_channels_list[0]; 8]
                } else {
                    [0, 1, 2, 3, 4, 5, 6, 7]
                },
                channel_mute: [false; 8],
                instrument_name: "".to_string(),
            };

            // すでに存在するパラメータで、かつパラメータを保持するなら上書きしない
            if !(params.contains_key(srn) && spc_load_config.preserve_source_parameter) {
                params.insert(*srn, new_param);
            }
        }
    }

    // 最初のMIDIイベントが発生する時刻をサーチ
    fn find_first_midi_event_time(
        config: &MIDIOutputConfigure,
        spc: &mut spc700::spc::SPC<spc700::mididsp::MIDIDSP>,
    ) -> u64 {
        let spc_64k_hz_cycle = config.spc_clockup_factor * CLOCK_TICK_CYCLE_64KHZ;
        let mut first_event_time_nanosec = 0;
        let mut cycle_count = 0;

        while first_event_time_nanosec < config.output_duration_msec * 1000_000 {
            // 32kHzタイマーティックするまで処理
            execute_spc_until_32k_hz_clock_tick(spc, &mut cycle_count, spc_64k_hz_cycle);
            if let Some(_) = spc.clock_tick_dsp() {
                return first_event_time_nanosec;
            }
            // 先に時間を進めると最初のイベントを見逃すのでここで時間を増加
            first_event_time_nanosec += CLOCK_TICK_CYCLE_32KHZ_NANOSEC;
        }

        first_event_time_nanosec
    }

    // 累積ティック数を計算
    fn compute_total_elapsed_ticks(
        config: &MIDIOutputConfigure,
        first_event_time_nanosec: u64,
        elapsed_time_nanosec: u64,
    ) -> u64 {
        let actual_nanosec = elapsed_time_nanosec + first_event_time_nanosec;

        let mut total_ticks = 0.0;
        for (i, &(begin_nanosec, bpm)) in config.beats_per_minutes.iter().enumerate() {
            // 区間が経過時間より後なら終了
            if begin_nanosec >= actual_nanosec {
                break;
            }

            // 現在のテンポ区間での経過時間 or 終了時刻
            let end_nanosec = config
                .beats_per_minutes
                .get(i + 1)
                .map_or(actual_nanosec, |(t, _)| (*t).min(actual_nanosec));

            // 積算区間の開始時刻
            let start_nanosec = begin_nanosec.max(first_event_time_nanosec);

            // 最初のイベントの前の時刻であればスキップ
            if end_nanosec <= start_nanosec {
                continue;
            }

            // ナノ秒あたりティック数
            let ticks_per_nanosec = (bpm as f64) * (config.ticks_per_quarter as f64) / 60e9;

            // 累積ティックに加算
            total_ticks += ((end_nanosec - begin_nanosec) as f64) * ticks_per_nanosec;
        }

        total_ticks.round() as u64
    }

    // トラックに指定時間分のMIDIイベントを出力
    fn dump_midi_events_to_track(
        config: &MIDIOutputConfigure,
        first_event_time_nanosec: u64,
        spc: &mut spc700::spc::SPC<spc700::mididsp::MIDIDSP>,
        track: &mut rimd::Track,
    ) {
        let spc_64k_hz_cycle = config.spc_clockup_factor * CLOCK_TICK_CYCLE_64KHZ;
        let mut cycle_count = 0;

        // 最初のイベント発生時刻まで空回し
        let mut total_elapsed_time_nanosec = 0;
        while total_elapsed_time_nanosec < first_event_time_nanosec {
            // 32kHzタイマーティックするまで処理
            execute_spc_until_32k_hz_clock_tick(spc, &mut cycle_count, spc_64k_hz_cycle);
            spc.clock_tick_dsp();
            total_elapsed_time_nanosec += CLOCK_TICK_CYCLE_32KHZ_NANOSEC;
        }

        let mut previous_elapsed_ticks = 0;
        total_elapsed_time_nanosec = 0;
        while total_elapsed_time_nanosec < config.output_duration_msec * 1000_000 {
            // 32kHzタイマーティックするまで処理
            execute_spc_until_32k_hz_clock_tick(spc, &mut cycle_count, spc_64k_hz_cycle);
            total_elapsed_time_nanosec += CLOCK_TICK_CYCLE_32KHZ_NANOSEC;
            // MIDI出力
            if let Some(out) = spc.clock_tick_dsp() {
                // 開始時刻からの累計ティック数と前回のティック数から差分計算
                let total_elapsed_ticks = Self::compute_total_elapsed_ticks(
                    config,
                    first_event_time_nanosec,
                    total_elapsed_time_nanosec,
                );
                let delta_ticks = total_elapsed_ticks - previous_elapsed_ticks;
                // メッセージ追記
                for i in 0..out.num_messages {
                    let msg = out.messages[i];
                    track.events.push(TrackEvent {
                        vtime: if i == 0 { delta_ticks } else { 0 },
                        event: MidiEvent::Midi(MidiMessage::from_bytes(
                            msg.data[..msg.length].to_vec(),
                        )),
                    });
                }
                previous_elapsed_ticks = total_elapsed_ticks;
            }
        }

        // 終端でノートオフが漏れているチャンネルにノートオフを送信
        {
            /// MIDIメッセージ：ノートオン
            const MIDIMSG_NOTE_ON: u8 = 0x90;
            /// MIDIメッセージ：ノートオフ
            const MIDIMSG_NOTE_OFF: u8 = 0x80;

            // ノートオンで終わっているノートリスト
            let mut noteon_ch_notes = vec![];
            let mut status_byte = 0;
            for e in &track.events {
                match &e.event {
                    MidiEvent::Midi(msg) => {
                        // ランニングステータスの更新
                        if msg.data.len() == 3 {
                            status_byte = msg.data[0];
                        }
                        // チャンネルとノート番号の組
                        let ch_note = if msg.data.len() == 3 {
                            (status_byte & 0xF, msg.data[1])
                        } else {
                            (status_byte & 0xF, msg.data[0])
                        };
                        // ステータスバイトからノートオン・ノートオフ判定
                        match status_byte & 0xF0 {
                            MIDIMSG_NOTE_ON => {
                                noteon_ch_notes.push(ch_note);
                            }
                            MIDIMSG_NOTE_OFF => {
                                // ノートオフが打たれたら除外
                                noteon_ch_notes.retain(|&x| x != ch_note);
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }

            // ノートオンが送信されて終わっているチャンネルにノートオフを送信
            for (ch, note) in noteon_ch_notes {
                track.events.push(TrackEvent {
                    vtime: 0,
                    event: MidiEvent::Midi(MidiMessage::from_bytes(
                        [MIDIMSG_NOTE_OFF | ch as u8, note, 0].to_vec(),
                    )),
                });
            }
        }
    }

    // SMFを作成
    pub fn create_smf(&self) -> Option<SMF> {
        if let Some(spc_file) = &self.spc_file {
            let config = self.midi_output_configure.read().unwrap();
            let params = self.source_parameter.read().unwrap();

            let mut smf = SMF {
                format: SMFFormat::MultiTrack,
                tracks: Vec::new(),
                division: config.ticks_per_quarter as i16,
            };

            // SPCの作成
            let mut spc: spc700::spc::SPC<spc700::mididsp::MIDIDSP> = SPC::new();

            smf.tracks.push(Track {
                copyright: None,
                name: Some(String::from_utf8_lossy(&spc_file.header.music_title).to_string()),
                events: Vec::new(),
            });

            // メタイベントの設定
            // MIDIシステムの設定
            let sysex_msg = match config.midi_system {
                MIDISystem::NONE => None,
                MIDISystem::GMLevel1 => Some(MIDIMSG_SYSEX_GMLEVEL1_SYSTEM_ON.to_vec()),
                MIDISystem::GMLevel2 => Some(MIDIMSG_SYSEX_GMLEVEL2_SYSTEM_ON.to_vec()),
                MIDISystem::GS => Some(MIDIMSG_SYSEX_GS_RESET.to_vec()),
                MIDISystem::XG => Some(MIDIMSG_SYSEX_XG_SYSTEM_ON.to_vec()),
            };
            if let Some(mut sysex) = sysex_msg {
                // System Exclusiveのサイズを付加
                sysex.insert(1, sysex.len() as u8 - 1u8);
                smf.tracks[0].events.push(TrackEvent {
                    vtime: 0,
                    event: MidiEvent::Midi(MidiMessage::from_bytes(sysex)),
                });
            }
            // ドラムチャンネルの設定
            match config.midi_system {
                MIDISystem::NONE | MIDISystem::GMLevel1 | MIDISystem::GMLevel2 => {
                    // チェックのみ行う
                    for ch in 0..16 {
                        match &config.part_mode[ch] {
                            MIDIPartMode::GM(mode) => {
                                if ch == 9 {
                                    if *mode != GMPartMode::Drum {
                                        eprintln!(
                                            "Failed to output SMF; channel 9 is not set as drum mode"
                                        );
                                        return None;
                                    }
                                } else {
                                    if *mode != GMPartMode::Normal {
                                        eprintln!(
                                            "Failed to output SMF; channel {} is not set as normal (malodic) mode", ch
                                        );
                                        return None;
                                    }
                                }
                            }
                            _ => {
                                eprintln!(
                                    "Failed to output SMF; mismatch MIDI system and Channel mode system"
                                );
                                return None;
                            }
                        }
                    }
                }
                MIDISystem::GS | MIDISystem::XG => {
                    // 全チャンネル（パート）のモードを設定
                    for ch in 0..16 {
                        let mode = &config.part_mode[ch];
                        let is_drum_part = mode.is_drum_part();
                        // デフォルトがドラムパートに指定されている10chは変更があった場合明示的に送信
                        if is_drum_part || ((ch == 9) && !is_drum_part) {
                            let mut sysex = match &config.part_mode[ch] {
                                MIDIPartMode::GS(mode) => {
                                    if (ch == 9) && (*mode == GSPartMode::RhythmMAP1) {
                                        continue;
                                    }
                                    generate_gs_part_mode_sysex_message(ch as u8, &mode)
                                }
                                MIDIPartMode::XG(mode) => {
                                    if (ch == 9) && (*mode == XGPartMode::DrumSetup1) {
                                        continue;
                                    }
                                    generate_xg_part_mode_sysex_message(ch as u8, &mode)
                                }
                                _ => {
                                    eprintln!(
                                    "Failed to output SMF; mismatch MIDI system and Channel mode system"
                                );
                                    return None;
                                }
                            };
                            // System Exclusiveのサイズを付加
                            sysex.insert(1, sysex.len() as u8 - 1u8);
                            smf.tracks[0].events.push(TrackEvent {
                                vtime: 0,
                                event: MidiEvent::Midi(MidiMessage::from_bytes(sysex)),
                            });
                        }
                    }
                }
            }

            // トラック全体で発生する最初のイベント時刻を探索
            let first_event_time_nanosec = if config.trim_leading_nonevents_period {
                // SPC初期化・パラメータ設定
                spc.initialize(
                    &spc_file.header.spc_register,
                    &spc_file.ram,
                    &spc_file.dsp_register,
                );
                apply_source_parameter(&mut spc, &config, &params);

                Self::find_first_midi_event_time(&config, &mut spc)
            } else {
                0
            };

            // テンポチェンジ出力
            {
                let mut previous_elapsed_ticks = 0;
                for (nanosec, bpm) in &config.beats_per_minutes {
                    let total_elapsed_ticks = Self::compute_total_elapsed_ticks(
                        &config,
                        first_event_time_nanosec,
                        *nanosec,
                    );
                    let delta_ticks = total_elapsed_ticks - previous_elapsed_ticks;
                    let quarter_usec = (60_000_000.0 / bpm) as u32;
                    smf.tracks[0].events.push(TrackEvent {
                        vtime: delta_ticks,
                        event: MidiEvent::Meta(MetaEvent::tempo_setting(quarter_usec)),
                    });
                    previous_elapsed_ticks = total_elapsed_ticks;
                }
            }

            // MIDIチャンネルごとに出力
            for midi_ch in 0..16 {
                // ドラム音色をトラックに分ける場合はいったんスキップ
                if config.part_mode[midi_ch].is_drum_part()
                    && config.split_drum_into_separate_tracks
                {
                    continue;
                }

                let mut track = Track {
                    copyright: None,
                    name: None,
                    events: Vec::new(),
                };

                // SPC初期化
                spc.initialize(
                    &spc_file.header.spc_register,
                    &spc_file.ram,
                    &spc_file.dsp_register,
                );

                // パラメータ適用
                apply_source_parameter(&mut spc, &config, &params);

                // 出力先チャンネルがmidi_ch以外になっているルーティングをミュート
                let mut track_names = vec![];
                let mut exist_routing_in_track = false;
                for (srn_no, param) in params.iter() {
                    let mut exist_routing = false;
                    for ch in 0..8 {
                        if param.channel_routing[ch] != midi_ch as u8 {
                            let value = 0x80 | ((ch << 4) as u8) | param.channel_routing[ch];
                            write_dsp_register(&mut spc, DSP_ADDRESS_SRCN_TARGET, *srn_no);
                            write_dsp_register(&mut spc, DSP_ADDRESS_SRCN_CHANNEL_ROUTING, value);
                        } else {
                            exist_routing = true;
                        }
                    }
                    if exist_routing {
                        exist_routing_in_track = true;
                        if param.instrument_name != "" {
                            track_names.push(param.instrument_name.clone());
                        }
                    }
                }

                // トラックに出力
                if exist_routing_in_track {
                    // トラックに含まれる名前を連結してメタイベントに登録
                    if track_names.len() > 0 {
                        track.events.push(TrackEvent {
                            vtime: 0,
                            event: MidiEvent::Meta(MetaEvent::sequence_or_track_name(
                                track_names.join("/"),
                            )),
                        });
                    }
                    Self::dump_midi_events_to_track(
                        &config,
                        first_event_time_nanosec,
                        &mut spc,
                        &mut track,
                    );
                    if track.events.len() > 0 {
                        smf.tracks.push(track);
                    }
                }
            }

            // ドラム音色をサンプル単位でトラックに分割
            if config.split_drum_into_separate_tracks {
                for (srn_no, param) in params.iter() {
                    if (param.program.clone() as u8) >= 0x80 {
                        for midi_ch in 0..16 {
                            // ドラム音色を含まないチャンネルはスキップ
                            if !config.part_mode[midi_ch].is_drum_part() {
                                continue;
                            }

                            let mut track = Track {
                                copyright: None,
                                name: None,
                                events: Vec::new(),
                            };

                            // SPC初期化
                            spc.initialize(
                                &spc_file.header.spc_register,
                                &spc_file.ram,
                                &spc_file.dsp_register,
                            );

                            // パラメータ適用
                            apply_source_parameter(&mut spc, &config, &params);

                            // srn_no以外を全てミュート
                            for (another_srn_no, _) in params.iter() {
                                if another_srn_no != srn_no {
                                    write_dsp_register(
                                        &mut spc,
                                        DSP_ADDRESS_SRCN_TARGET,
                                        *another_srn_no,
                                    );
                                    write_dsp_register(&mut spc, DSP_ADDRESS_SRCN_FLAG, 0x80);
                                }
                            }

                            // 出力先チャンネルがmidi_ch以外になっているルーティングをミュート
                            let mut exist_routing = false;
                            for ch in 0..8 {
                                if param.channel_routing[ch] != midi_ch as u8 {
                                    let value =
                                        0x80 | ((ch << 4) as u8) | param.channel_routing[ch];
                                    write_dsp_register(&mut spc, DSP_ADDRESS_SRCN_TARGET, *srn_no);
                                    write_dsp_register(
                                        &mut spc,
                                        DSP_ADDRESS_SRCN_CHANNEL_ROUTING,
                                        value,
                                    );
                                } else {
                                    exist_routing = true;
                                }
                            }

                            // トラックに出力
                            if exist_routing {
                                // トラック名があれば追加
                                if param.instrument_name != "" {
                                    track.events.push(TrackEvent {
                                        vtime: 0,
                                        event: MidiEvent::Meta(MetaEvent::sequence_or_track_name(
                                            param.instrument_name.clone(),
                                        )),
                                    });
                                }
                                Self::dump_midi_events_to_track(
                                    &config,
                                    first_event_time_nanosec,
                                    &mut spc,
                                    &mut track,
                                );
                                if track.events.len() > 0 {
                                    smf.tracks.push(track);
                                }
                            }
                        }
                    }
                }
            }

            Some(smf)
        } else {
            None
        }
    }

    // JSON生成
    pub fn create_json(&self) -> serde_json::Value {
        let config = self.midi_output_configure.read().unwrap();
        let params = self.source_parameter.read().unwrap();
        json!(ExportInformation {
            tool_information: format!("{} Ver.{}", SPC2MIDI2_TITLE_STR, env!("CARGO_PKG_VERSION")),
            midi_output_configure: config.clone(),
            source_parameter: params.clone(),
        })
    }

    // 再生開始
    fn play_start(&mut self) -> Result<(), cpal::Error> {
        const NUM_CHANNELS: usize = 2;

        // SPCの参照をクローン
        let (pcm_spc, midi_spc) =
            if let (Some(pcm_spc_ref), Some(midi_spc_ref)) = (&self.pcm_spc, &self.midi_spc) {
                (pcm_spc_ref.clone(), midi_spc_ref.clone())
            } else {
                return Ok(());
            };

        // オーディオデバイスとMIDI出力ポートの存在確認
        if self.stream_device.is_none() || self.stream_config.is_none() {
            return Err(cpal::Error::with_message(
                cpal::ErrorKind::DeviceNotAvailable,
                "There are no devices",
            ));
        }
        let stream_device = self.stream_device.clone().unwrap();
        let stream_config = self.stream_config.clone().unwrap();

        let midi_out_conn = if let Some(midi_out_conn_ref) = &self.midi_out_conn {
            midi_out_conn_ref.clone()
        } else {
            return Err(cpal::Error::with_message(
                cpal::ErrorKind::DeviceNotAvailable,
                "Failed to prepare MIDI playback",
            ));
        };

        // リサンプラ初期化 32kHz -> デバイスの出力レート変換となるように
        let latency = self.audio_output_latency_msec.load(Ordering::Relaxed) as f64 / 1000.0;
        let (mut prod, mut cons) = fixed_resample::resampling_channel::<f32, NUM_CHANNELS>(
            NonZero::new(NUM_CHANNELS).unwrap(),
            SPC_SAMPLING_RATE,
            stream_config.sample_rate,
            fixed_resample::ResamplingChannelConfig {
                latency_seconds: latency,
                capacity_seconds: 3.0 * latency, // 2倍程度確保するべしとあるが、余裕を見て3倍
                overflow_autocorrect_percent_threshold: None, // capacityを大きくするとOverflowと判定されやすくなるため判定を無効に
                ..Default::default()
            },
        );

        // SPCのミュートフラグ取得・設定
        {
            let flags = self.channel_mute_flags.load(Ordering::Relaxed);
            let pcm_on = self.pcm_spc_on.load(Ordering::Relaxed);
            let midi_on = self.midi_spc_on.load(Ordering::Relaxed);
            let mut pcm_spc = pcm_spc.lock().unwrap();
            let mut midi_spc = midi_spc.lock().unwrap();
            write_dsp_register(
                &mut pcm_spc,
                DSP_ADDRESS_CHANNEL_MUTE,
                if pcm_on { flags } else { 0xFF },
            );
            write_dsp_register(
                &mut midi_spc,
                DSP_ADDRESS_CHANNEL_MUTE,
                if midi_on { flags } else { 0xFF },
            );
        }

        // SPCにパラメータ適用
        self.apply_source_parameter();

        // MIDI出力サイズ
        let midi_output_bytes = self.midi_output_bytes.clone();

        // 再生速度
        let pcm_playback_speed = self.preview_playback_speed.clone();

        // 32kHzティックカウント
        let pcm_32k_ticks = self.spc_32k_ticks.clone();

        // 再生ストリーム作成
        let mut spc_cycle_count = 0;
        let mut accum_32khz_ticks = 0.0;
        let stream = match stream_device.build_output_stream(
            stream_config,
            move |buffer: &mut [f32], _: &cpal::OutputCallbackInfo| {
                let speed = pcm_playback_speed.load(Ordering::Relaxed);
                let buffer_num_samples = buffer.len() / NUM_CHANNELS;

                // バッファを出力サンプルで埋める
                buffer.fill(0.0);
                let mut buffer_progress = 0;
                while buffer_progress < buffer_num_samples {
                    // 入力キューがいっぱいになるまで出力計算
                    if let Ok(mut spc) = pcm_spc.lock() {
                        let nsamples = prod.available_frames();
                        for _ in 0..nsamples {
                            // 発音スピード分32kHzティック
                            accum_32khz_ticks += speed;
                            while accum_32khz_ticks > 1.0 {
                                execute_spc_until_32k_hz_clock_tick(
                                    &mut spc,
                                    &mut spc_cycle_count,
                                    CLOCK_TICK_CYCLE_64KHZ,
                                );
                                accum_32khz_ticks -= 1.0;
                                pcm_32k_ticks.fetch_add(1, Ordering::Relaxed);
                            }
                            // PCM出力
                            if let Some(pcm) = spc.clock_tick_dsp() {
                                // レート変換にpush
                                prod.push_interleaved(&[
                                    (pcm[0] as f32) * PCM_NORMALIZE_CONST,
                                    (pcm[1] as f32) * PCM_NORMALIZE_CONST,
                                ]);
                            }
                        }
                    }

                    // リサンプラー出力を取り出してバッファに書き出し
                    let num_outputs = (buffer_num_samples - buffer_progress)
                        .min(cons.available_frames())
                        .max(0);
                    let status = cons.read_interleaved(
                        &mut buffer[buffer_progress * NUM_CHANNELS
                            ..(buffer_progress + num_outputs) * NUM_CHANNELS],
                    );
                    if let ReadStatus::UnderflowOccurred { .. } = status {
                        eprintln!("input stream fell behind: try increasing channel latency");
                    }

                    buffer_progress += num_outputs;
                }
            },
            |err| eprintln!("[{}] {err}", SPC2MIDI2_TITLE_STR),
            None,
        ) {
            Ok(stream) => stream,
            Err(_) => {
                return Err(cpal::Error::with_message(
                    cpal::ErrorKind::DeviceNotAvailable,
                    "Playback error",
                ))
            }
        };

        // MIDIのシステムとチャンネルモードを設定
        if let Ok(config) = self.midi_output_configure.read() {
            self.send_midi_system_sysex_message(&config);
            self.send_channel_mode_sysex_message(&config);
        }

        // 32kHzティックカウント
        let mut midi_32k_ticks = 0;
        let master_32k_ticks = self.spc_32k_ticks.clone();
        let mut initial_ticks = true;

        // MIDI再生スレッドを有効に
        self.midi_thread_running.store(true, Ordering::Relaxed);

        // MIDI再生スレッド生成
        let midi_thread_running = self.midi_thread_running.clone();
        let is_playing = self.stream_is_playing.clone();
        let midi_output_configure = self.midi_output_configure.clone();
        let mut midi_cycle_count = 0;
        let mut midi_accum_32khz_ticks = 0.0;
        let midi_playback_speed = self.preview_playback_speed.clone();
        let _midi_thread = thread::spawn(move || {
            while midi_thread_running.load(Ordering::Relaxed) {
                let interval = Duration::from_nanos(CLOCK_TICK_CYCLE_32KHZ_NANOSEC);
                let mut next = Instant::now();
                while is_playing.load(Ordering::Relaxed) {
                    // 64kHzのサイクル数
                    let spc_64k_hz_cycle = if let Ok(config) = midi_output_configure.read() {
                        config.spc_clockup_factor * CLOCK_TICK_CYCLE_64KHZ
                    } else {
                        CLOCK_TICK_CYCLE_64KHZ
                    };
                    // 再生速度
                    let speed = midi_playback_speed.load(Ordering::Relaxed);
                    // MIDIのティックカウントを追従
                    let master_32k_ticks = master_32k_ticks.load(Ordering::Relaxed);
                    if initial_ticks {
                        const INITIAL_TICKS: u64 = (SPC_SAMPLING_RATE / 2) as u64;
                        // ある程度のティックが過ぎたらマスターティックと強制的に一致させて適応開始
                        if master_32k_ticks >= INITIAL_TICKS {
                            midi_32k_ticks = master_32k_ticks;
                            initial_ticks = false;
                        }
                    }
                    // 処理回数ループの決定
                    const MIDI_TICK_MARGIN: u64 = 320;
                    let loops = if initial_ticks {
                        // 再生開始直後はタイマー精度を信じる
                        // PCM出力がバッファリングのために急増するため
                        1
                    } else if (midi_32k_ticks + MIDI_TICK_MARGIN) < master_32k_ticks {
                        // MIDIが遅れている場合は2倍速
                        2
                    } else if midi_32k_ticks > (master_32k_ticks + MIDI_TICK_MARGIN) {
                        // MIDIが早すぎる場合はループを回さない
                        0
                    } else {
                        // それ以外はタイマー精度を信じて1回処理
                        1
                    };
                    for _ in 0..loops {
                        let mut midispc = midi_spc.lock().unwrap();
                        // 発音スピード分32kHzティック
                        midi_accum_32khz_ticks += speed;
                        while midi_accum_32khz_ticks > 1.0 {
                            execute_spc_until_32k_hz_clock_tick(
                                &mut midispc,
                                &mut midi_cycle_count,
                                spc_64k_hz_cycle,
                            );
                            midi_accum_32khz_ticks -= 1.0;
                            midi_32k_ticks += 1;
                        }
                        // MIDI出力
                        if let Some(msgs) = midispc.clock_tick_dsp() {
                            let mut midi_bytes = 0;
                            // MIDI出力のロック
                            let mut conn_out = midi_out_conn.lock().unwrap();
                            for i in 0..msgs.num_messages {
                                let msg = msgs.messages[i];
                                conn_out.send(&msg.data[..msg.length]).unwrap();
                                midi_bytes += msg.length;
                            }
                            midi_output_bytes.fetch_add(midi_bytes, Ordering::Relaxed);
                        }
                    }
                    // ビジーループで待つ
                    next += interval;
                    while Instant::now() < next {
                        thread::yield_now();
                    }
                }
            }
        });

        // 再生開始
        self.stream_is_playing.store(true, Ordering::Relaxed);
        stream.play()?;
        self.stream = Some(stream);

        Ok(())
    }

    // プレビュー再生開始
    fn srn_play_start(&mut self, srn_no: u8) -> Result<(), cpal::Error> {
        const NUM_CHANNELS: usize = 2;

        // 再生対象の音源をコピー
        let infos = self.source_infos.read().unwrap();
        let source = if let Some(srn) = infos.get(&srn_no) {
            srn.clone()
        } else {
            return Ok(());
        };

        // オーディオデバイスの存在確認
        if self.stream_device.is_none() || self.stream_config.is_none() {
            return Err(cpal::Error::with_message(
                cpal::ErrorKind::DeviceNotAvailable,
                "There are no devices",
            ));
        }
        let stream_device = self.stream_device.clone().unwrap();
        let stream_config = self.stream_config.clone().unwrap();

        // リサンプラ初期化 32kHz -> デバイスの出力レート変換となるように
        let latency = self.audio_output_latency_msec.load(Ordering::Relaxed) as f64 / 1000.0;
        let (mut prod, mut cons) = fixed_resample::resampling_channel::<f32, NUM_CHANNELS>(
            NonZero::new(NUM_CHANNELS).unwrap(),
            SPC_SAMPLING_RATE,
            stream_config.sample_rate,
            fixed_resample::ResamplingChannelConfig {
                latency_seconds: latency,
                capacity_seconds: 3.0 * latency, // 2倍程度確保するべしとあるが、余裕を見て3倍
                overflow_autocorrect_percent_threshold: None, // capacityを大きくするとOverflowと判定されやすくなるため判定を無効に
                ..Default::default()
            },
        );

        assert_eq!(NUM_CHANNELS, stream_config.channels as usize);

        // ループフラグ・プレビューボリューム
        let preview_loop = self.preview_loop.clone();
        let preview_volume = self.preview_volume.clone();
        const PREVIEW_VOLUME_NORMALIZE_VALUE: f32 = 1.0 / 128.0;

        let mut end_passed = false;

        // デコーダ作成
        let mut decoder = Decoder::new();
        let ram = if let Some(spc_ref) = &self.pcm_spc {
            let spc = spc_ref.clone();
            if let Ok(spc) = spc.lock() {
                Box::new(spc.ram.clone())
            } else {
                return Err(cpal::Error::with_message(
                    cpal::ErrorKind::DeviceNotAvailable,
                    "None of SPC initialized",
                ));
            }
        } else {
            return Err(cpal::Error::with_message(
                cpal::ErrorKind::DeviceNotAvailable,
                "None of SPC initialized",
            ));
        };
        decoder.keyon(ram.as_ref(), source.dir_address);

        // 再生ストリーム作成
        let stream = match stream_device.build_output_stream(
            stream_config,
            move |buffer: &mut [f32], _: &cpal::OutputCallbackInfo| {
                let buffer_num_samples = buffer.len() / NUM_CHANNELS;
                let volume = preview_volume.load(Ordering::Relaxed) as f32
                    * PREVIEW_VOLUME_NORMALIZE_VALUE
                    * PCM_NORMALIZE_CONST;

                // バッファを出力サンプルで埋める
                buffer.fill(0.0);
                let mut buffer_progress = 0;
                while buffer_progress < buffer_num_samples {
                    // 入力キューがいっぱいになるまで出力計算
                    let nsamples = prod.available_frames();
                    for _ in 0..nsamples {
                        // レート変換にpush
                        // モノラルチャンネル信号をチャンネル数分コピー
                        // TODO: ピッチ変更再生
                        let pcm = if end_passed {
                            0.0
                        } else {
                            volume * (decoder.process(ram.as_ref(), 0x1000) as f32)
                        };
                        prod.push_interleaved(&[pcm; NUM_CHANNELS]);
                        // 再生終了
                        if decoder.end {
                            if !decoder.loop_flag || !preview_loop.load(Ordering::Relaxed) {
                                end_passed = true;
                            }
                        }
                    }

                    // リサンプラー出力を取り出してバッファに書き出し
                    let num_outputs = (buffer_num_samples - buffer_progress)
                        .min(cons.available_frames())
                        .max(0);
                    let status = cons.read_interleaved(
                        &mut buffer[buffer_progress * NUM_CHANNELS
                            ..(buffer_progress + num_outputs) * NUM_CHANNELS],
                    );
                    if let ReadStatus::UnderflowOccurred { .. } = status {
                        eprintln!("input stream fell behind: try increasing channel latency");
                    }

                    buffer_progress += num_outputs;
                }
            },
            |err| eprintln!("[{}] {err}", SPC2MIDI2_TITLE_STR),
            None,
        ) {
            Ok(stream) => stream,
            Err(_) => {
                return Err(cpal::Error::with_message(
                    cpal::ErrorKind::DeviceNotAvailable,
                    "Failed to start playback",
                ))
            }
        };

        // 再生開始
        self.stream_is_playing.store(true, Ordering::Relaxed);
        stream.play()?;
        self.stream = Some(stream);

        Ok(())
    }

    // MIDIの全ての音を止める
    fn stop_midi_all_sound(&mut self) {
        if let Some(midi_out_conn_ref) = &self.midi_out_conn {
            let midi_out_conn = midi_out_conn_ref.clone();
            let mut conn_out = midi_out_conn.lock().unwrap();
            for ch in 0..16 {
                conn_out
                    .send(&[MIDIMSG_MODE | ch, MIDIMSG_MODE_ALL_SOUND_OFF, 0])
                    .unwrap();
            }
        }
    }

    // MIDIの全てのノートを止める
    fn stop_midi_all_notes(&mut self) {
        if let Some(midi_out_conn_ref) = &self.midi_out_conn {
            let midi_out_conn = midi_out_conn_ref.clone();
            let mut conn_out = midi_out_conn.lock().unwrap();
            for ch in 0..16 {
                conn_out
                    .send(&[MIDIMSG_MODE | ch, MIDIMSG_MODE_ALL_NOTES_OFF, 0])
                    .unwrap();
            }
        }
    }

    // MIDIシステムを切り替えるSystem Exclusiveを送信
    fn send_midi_system_sysex_message(&self, config: &MIDIOutputConfigure) {
        if let Some(midi_out_conn_ref) = &self.midi_out_conn {
            let midi_out_conn = midi_out_conn_ref.clone();
            let mut conn_out = midi_out_conn.lock().unwrap();
            match config.midi_system {
                MIDISystem::NONE => {
                    // GM1システムオンしてからオフ
                    conn_out.send(&MIDIMSG_SYSEX_GMLEVEL1_SYSTEM_ON).unwrap();
                    conn_out.send(&MIDIMSG_SYSEX_GMLEVEL1_SYSTEM_OFF).unwrap();
                }
                MIDISystem::GMLevel1 => {
                    conn_out.send(&MIDIMSG_SYSEX_GMLEVEL1_SYSTEM_ON).unwrap();
                }
                MIDISystem::GMLevel2 => {
                    conn_out.send(&MIDIMSG_SYSEX_GMLEVEL2_SYSTEM_ON).unwrap();
                }
                MIDISystem::GS => {
                    conn_out.send(&MIDIMSG_SYSEX_GS_RESET).unwrap();
                }
                MIDISystem::XG => {
                    conn_out.send(&MIDIMSG_SYSEX_XG_SYSTEM_ON).unwrap();
                }
            }
        }
    }

    // チャンネル（パート）モードを設定するSystem Exclusiveを送信
    fn send_channel_mode_sysex_message(&self, config: &MIDIOutputConfigure) {
        // チャンネルモードの再設定
        match config.midi_system {
            MIDISystem::GS | MIDISystem::XG => {
                if let Some(midi_out_conn_ref) = &self.midi_out_conn {
                    let midi_out_conn = midi_out_conn_ref.clone();
                    let mut conn_out = midi_out_conn.lock().unwrap();
                    for ch in 0..16 {
                        // System Exclusiveメッセージの生成
                        let sysex = match &config.part_mode[ch] {
                            MIDIPartMode::GS(mode) => {
                                generate_gs_part_mode_sysex_message(ch as u8, &mode)
                            }
                            MIDIPartMode::XG(mode) => {
                                generate_xg_part_mode_sysex_message(ch as u8, &mode)
                            }
                            _ => unreachable!("invalid MIDI system!"),
                        };
                        // System Exclusiveメッセージ送信
                        conn_out.send(&sysex).unwrap();
                    }
                }
            }
            _ => {}
        }
    }

    // MIDIの特定チャンネルの音を止める
    fn stop_midi_channel_sound(&mut self, ch: u8) {
        if let Some(midi_out_conn_ref) = &self.midi_out_conn {
            let midi_out_conn = midi_out_conn_ref.clone();
            let mut conn_out = midi_out_conn.lock().unwrap();
            // ATENSION! MIDIVoiceは0..7chにある前提
            conn_out
                .send(&[MIDIMSG_MODE | ch, MIDIMSG_MODE_ALL_SOUND_OFF, 0])
                .unwrap();
        }
    }

    // 再生停止
    fn stream_play_stop(&mut self) -> Result<(), cpal::Error> {
        if let Some(stream) = &self.stream {
            self.stream_is_playing.store(false, Ordering::Relaxed);
            stream.pause()?;
            self.stream = None;
        }
        self.midi_thread_running.store(false, Ordering::Relaxed);
        self.stop_midi_all_sound();

        // Stopの場合は再生サンプル数をリセット
        self.spc_32k_ticks.store(0, Ordering::Relaxed);
        self.midi_output_bytes.store(0, Ordering::Relaxed);

        Ok(())
    }

    // 再生一時停止
    fn stream_play_pause(&mut self) -> Result<(), cpal::Error> {
        if let Some(stream) = &self.stream {
            self.stream_is_playing.store(false, Ordering::Relaxed);
            stream.pause()?;
        }
        self.stop_midi_all_notes();
        Ok(())
    }

    // 再生再開
    fn stream_play_resume(&mut self) -> Result<(), cpal::Error> {
        self.stream_is_playing.store(true, Ordering::Relaxed);
        if let Some(stream) = &self.stream {
            stream.play()?;
        }
        Ok(())
    }

    // MIDI楽器音をプレビュー
    fn preview_midi_sound(&self, srn_no: u8) {
        // 再生時のパラメータ設定
        let params = self.source_parameter.read().unwrap();
        let param = params.get(&srn_no).unwrap();
        let program = param.program.clone() as u8;
        let velocity = param.noteon_velocity;
        let center_note = param.center_note as f32 / 512.0;
        let note = center_note.round() as u8;

        // MIDI出力の作成
        let midi_out_conn = if let Some(midi_out_conn_ref) = &self.midi_out_conn {
            midi_out_conn_ref.clone()
        } else {
            // TODO: エラーにした方が良い
            return;
        };
        let mut conn_out = midi_out_conn.lock().unwrap();

        // 最初に見つかったドラムパートでプレビューする
        let mut drum_preview_channel = 8u8;
        if let Ok(config) = self.midi_output_configure.read() {
            for ch in 8..16 {
                if config.part_mode[ch].is_drum_part() {
                    drum_preview_channel = ch as u8;
                    break;
                }
            }
        }

        // ノートオン
        if program < 0x80 {
            // ピッチベンド設定
            let cc_msg = MIDIMSG_CONTROL_CHANGE | MIDI_PREVIEW_CHANNEL;
            let sensitivity = param.pitch_bend_width;
            conn_out.send(&[cc_msg, MIDICC_RPN_MSB, 0x00]).unwrap();
            conn_out.send(&[cc_msg, MIDICC_RPN_LSB, 0x00]).unwrap();
            conn_out
                .send(&[cc_msg, MIDICC_RPN_DATA_ENTRY_LSB, sensitivity])
                .unwrap();
            conn_out
                .send(&[cc_msg, MIDICC_RPN_DATA_ENTRY_MSB, 0])
                .unwrap();
            let pitch_bend = (((center_note - note as f32) / sensitivity as f32 * 8192.0)
                .clamp(-8192.0, 8191.0) as i16
                + 8192) as u16;
            conn_out
                .send(&[
                    MIDIMSG_PITCH_BEND | MIDI_PREVIEW_CHANNEL,
                    (pitch_bend & 0x7F) as u8,        // LSB
                    ((pitch_bend >> 7) & 0x7F) as u8, // MSB
                ])
                .unwrap();
            // プログラムチェンジ
            conn_out
                .send(&[MIDIMSG_PROGRAM_CHANGE | MIDI_PREVIEW_CHANNEL, program])
                .unwrap();
            // ノートオン
            conn_out
                .send(&[MIDIMSG_NOTE_ON | MIDI_PREVIEW_CHANNEL, note, velocity])
                .unwrap();
        } else {
            // ドラム音色
            conn_out
                .send(&[
                    MIDIMSG_NOTE_ON | drum_preview_channel,
                    program - 0x80,
                    velocity,
                ])
                .unwrap();
        }

        // プレビュー時間流す
        thread::sleep(Duration::from_millis(MIDI_PREVIEW_DURATION_MSEC));

        // ノートオフ
        if program < 0x80 {
            conn_out
                .send(&[MIDIMSG_NOTE_OFF | MIDI_PREVIEW_CHANNEL, note, 0])
                .unwrap();
        } else {
            // ドラム音色
            conn_out
                .send(&[MIDIMSG_NOTE_OFF | drum_preview_channel, program - 0x80, 0])
                .unwrap();
        }
    }

    // 音源パラメータをDSPに適用
    fn apply_source_parameter(&mut self) {
        if let (Ok(config), Ok(params)) = (
            self.midi_output_configure.read(),
            self.source_parameter.read(),
        ) {
            if let Some(midi_spc_ref) = &self.midi_spc {
                let midi_spc = midi_spc_ref.clone();
                if let Ok(mut midispc) = midi_spc.lock() {
                    apply_source_parameter(&mut midispc, &config, &params);
                }
            }
            if let Some(pcm_spc_ref) = &self.pcm_spc {
                let pcm_spc = pcm_spc_ref.clone();
                if let Ok(mut pcmspc) = pcm_spc.lock() {
                    apply_source_parameter(&mut pcmspc, &config, &params);
                }
            }
        }
    }

    // ドラムパートのチャンネルを得る
    fn get_drum_channels_list(&self) -> Vec<u8> {
        let mut drum_ch = vec![];
        if let Ok(config) = self.midi_output_configure.read() {
            for ch in 8..16 {
                if config.part_mode[ch].is_drum_part() {
                    drum_ch.push(ch as u8);
                }
            }
        }
        drum_ch
    }
}

/// 次のクロックサイクルまでSPCを実行
fn execute_spc_until_next_clock<T>(
    spc: &mut spc700::spc::SPC<T>,
    accum_cycles: &mut u32,
    clock_cycle: u32,
) where
    T: SPCDSP,
{
    while *accum_cycles < clock_cycle {
        *accum_cycles += spc.execute_step() as u32;
    }

    *accum_cycles -= clock_cycle;
}

/// 次の32kHzティックまでSPCを実行
fn execute_spc_until_32k_hz_clock_tick<T>(
    spc: &mut spc700::spc::SPC<T>,
    accum_cycles: &mut u32,
    clock_64k_hz_cycle: u32,
) where
    T: SPCDSP,
{
    for _ in 0..2 {
        execute_spc_until_next_clock(spc, accum_cycles, clock_64k_hz_cycle);
        spc.clock_tick_64k_hz();
    }
}

/// DSPレジスタ書き込み
fn write_dsp_register<T>(spc: &mut spc700::spc::SPC<T>, address: u8, value: u8)
where
    T: SPCDSP,
{
    // アドレスをバックアップ
    let address_backup = spc.read_ram_u8(SPC_ADDRESS_DSPADDR);

    // DSPレジスタ書き込み
    spc.write_ram_u8(SPC_ADDRESS_DSPADDR, address);
    spc.write_ram_u8(SPC_ADDRESS_DSPDATA, value);

    // レジスタを復帰
    spc.write_ram_u8(SPC_ADDRESS_DSPADDR, address_backup);
}

/// DSPレジスタ読み込み
fn read_dsp_register<T>(spc: &mut spc700::spc::SPC<T>, address: u8) -> u8
where
    T: SPCDSP,
{
    // アドレスをバックアップ
    let address_backup = spc.read_ram_u8(SPC_ADDRESS_DSPADDR);

    // DSPレジスタ読み込み
    spc.write_ram_u8(SPC_ADDRESS_DSPADDR, address);
    let ret = spc.read_ram_u8(SPC_ADDRESS_DSPDATA);

    // レジスタを復帰
    spc.write_ram_u8(SPC_ADDRESS_DSPADDR, address_backup);

    ret
}

/// 音源パラメータをDSPに適用
fn apply_source_parameter<T>(
    spc: &mut spc700::spc::SPC<T>,
    config: &MIDIOutputConfigure,
    source_params: &BTreeMap<u8, SourceParameter>,
) where
    T: SPCDSP,
{
    // 音源に依存するパラメータ
    for (srn_no, param) in source_params.iter() {
        write_dsp_register(spc, DSP_ADDRESS_SRCN_TARGET, *srn_no);
        let mut flag = 0;
        if param.mute {
            flag |= 0x80;
        }
        if param.envelope_as_expression {
            flag |= 0x40;
        }
        if param.update_parameter_after_noteon {
            flag |= 0x20;
        }
        if param.retrigger_noteon_on_exceed_pitch_bend_width {
            flag |= 0x10;
        }
        write_dsp_register(spc, DSP_ADDRESS_SRCN_FLAG, flag);
        write_dsp_register(spc, DSP_ADDRESS_SRCN_PROGRAM, param.program.clone() as u8);
        write_dsp_register(spc, DSP_ADDRESS_SRCN_NOTEON_VELOCITY, param.noteon_velocity);
        write_dsp_register(
            spc,
            DSP_ADDRESS_SRCN_CENTER_NOTE_HIGH,
            ((param.center_note >> 8) & 0xFF) as u8,
        );
        write_dsp_register(
            spc,
            DSP_ADDRESS_SRCN_CENTER_NOTE_LOW,
            ((param.center_note >> 0) & 0xFF) as u8,
        );
        write_dsp_register(
            spc,
            DSP_ADDRESS_SRCN_VOLUME,
            if param.auto_volume { 0x80 } else { 0x00 } | param.fixed_volume,
        );
        write_dsp_register(
            spc,
            DSP_ADDRESS_SRCN_PAN,
            if param.auto_pan { 0x80 } else { 0x00 } | param.fixed_pan,
        );
        write_dsp_register(
            spc,
            DSP_ADDRESS_SRCN_PITCHBEND_SENSITIVITY,
            if param.enable_pitch_bend { 0x80 } else { 0x00 } | param.pitch_bend_width,
        );
        write_dsp_register(
            spc,
            DSP_ADDRESS_SRCN_REVERB_SEND,
            if param.echo_as_reverb_send {
                0x80
            } else {
                0x00
            } | param.fixed_reverb_send,
        );
        write_dsp_register(spc, DSP_ADDRESS_SRCN_CHORUS_SEND, param.chorus_send);
        for ch in 0..8 {
            let value = if param.channel_mute[ch] { 0x80 } else { 0x00 }
                | (ch << 4) as u8
                | param.channel_routing[ch];
            write_dsp_register(spc, DSP_ADDRESS_SRCN_CHANNEL_ROUTING, value);
        }
    }
    // 音源に依存しないパラメータ
    write_dsp_register(
        spc,
        DSP_ADDRESS_PLAYBACK_PARAMETER_UPDATE_PERIOD,
        config.playback_parameter_update_period,
    );
    let mut flag = 0;
    match config.volume_curve {
        VolumeCurve::SquareRoot => flag |= 0x00,
        VolumeCurve::Log => flag |= 0x40,
        VolumeCurve::Linear => flag |= 0x80,
    }
    write_dsp_register(spc, DSP_ADDRESS_CONFIGURE_FLAG, flag);
}

#[derive(Debug, Clone)]
pub enum Error {
    DialogClosed,
    IoError(io::ErrorKind),
}

async fn open_file() -> Result<(PathBuf, LoadedFile), Error> {
    let picked_file = AsyncFileDialog::new()
        .set_title("Open a file...")
        .add_filter("SPC or JSON", &["spc", "SPC", "json"])
        .pick_file()
        .await
        .ok_or(Error::DialogClosed)?;

    load_file(picked_file).await
}

async fn load_file(path: impl Into<PathBuf>) -> Result<(PathBuf, LoadedFile), Error> {
    let path = path.into();

    if let Some(extension) = path.extension().and_then(OsStr::to_str) {
        match extension.to_lowercase().as_str() {
            "spc" => {
                let data = std::fs::read(&path).unwrap();
                return Ok((path, LoadedFile::SPCFile(data.to_vec())));
            }
            "json" => {
                let string = std::fs::read_to_string(&path).unwrap();
                return Ok((path, LoadedFile::JSONFile(string)));
            }
            _ => {
                return Err(Error::IoError(io::ErrorKind::Unsupported));
            }
        }
    }

    return Err(Error::IoError(io::ErrorKind::Unsupported));
}

async fn save_smf(default_file_name: String, smf: SMF) -> Result<(), Error> {
    let picked_file = AsyncFileDialog::new()
        .set_file_name(default_file_name)
        .set_title("Save to a MIDI file...")
        .add_filter("SMF", &["mid", "midi", "MID"])
        .save_file()
        .await
        .ok_or(Error::DialogClosed)?;

    let writer = SMFWriter::from_smf(smf);
    match writer.write_to_file(picked_file.path()) {
        Ok(()) => Ok(()),
        _ => Err(Error::DialogClosed),
    }
}

async fn save_json(default_file_name: String, json: serde_json::Value) -> Result<(), Error> {
    let picked_file = AsyncFileDialog::new()
        .set_file_name(default_file_name)
        .set_title("Save to a JSON file...")
        .add_filter("JSON", &["json"])
        .save_file()
        .await
        .ok_or(Error::DialogClosed)?;

    match File::create(picked_file.path()) {
        Ok(file) => {
            let writer = BufWriter::new(file);
            serde_json::to_writer_pretty(writer, &json).expect("Faied to write json");
            Ok(())
        }
        _ => Err(Error::DialogClosed),
    }
}

// 再生情報の読み取り
fn read_playback_status<T>(spc: &mut spc700::spc::SPC<T>) -> PlaybackStatus
where
    T: SPCDSP,
{
    let mut status = PlaybackStatus::new();

    let noteon_flags = read_dsp_register(spc, DSP_ADDRESS_NOTEON);
    for ch in 0..8 {
        let ch_nibble = (ch as u8) << 4;
        status.noteon[ch] = ((noteon_flags >> ch) & 1) != 0;
        status.srn_no[ch] = read_dsp_register(spc, DSP_ADDRESS_V0SRCN | ch_nibble);
        let pitch_high = read_dsp_register(spc, DSP_ADDRESS_V0PITCHH | ch_nibble);
        let pitch_low = read_dsp_register(spc, DSP_ADDRESS_V0PITCHL | ch_nibble);
        status.pitch[ch] = ((pitch_high as u16) << 8) | (pitch_low as u16);
        status.envelope[ch] = read_dsp_register(spc, DSP_ADDRESS_V0ENVX | ch_nibble);
        status.volume[ch][0] = read_dsp_register(spc, DSP_ADDRESS_V0VOLL | ch_nibble) as i8;
        status.volume[ch][1] = read_dsp_register(spc, DSP_ADDRESS_V0VOLR | ch_nibble) as i8;
    }

    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spc_file_open_test() -> Result<(), Box<dyn std::error::Error>> {
        let test_files = [
            "./tests/data/forest_album_230125_spc_supermidipak/02_orphee.spc",
            "./tests/data/forest_album_230125_spc_supermidipak/03_cowctry_voice.spc",
        ];

        for file in test_files {
            let mut app = App::default();
            let data = Box::new(std::fs::read(&file)?);
            let _ = app.update(Message::FileOpened(Ok((
                file.into(),
                LoadedFile::SPCFile(*data),
            ))));

            assert!(app.spc_file.is_some());
            assert!(app.spc_file_path == Some(file.into()));
        }

        Ok(())
    }

    #[test]
    fn parameter_set_test() -> Result<(), Box<dyn std::error::Error>> {
        let test_files = ["./tests/data/forest_album_230125_spc_supermidipak/02_orphee.spc"];

        macro_rules! test_param_field(
            ($app:expr, $srn_no:expr, $field:tt, $expect:expr) => {
                {
                    let params = $app.source_parameter.clone();
                    let params = params.read().unwrap();
                    let param = params.get(&$srn_no).unwrap();
                    assert_eq!(param.$field, $expect);
                }
            }
        );

        for file in test_files {
            let mut app = App::default();
            let data = Box::new(std::fs::read(&file)?);
            let _ = app.update(Message::FileOpened(Ok((
                file.into(),
                LoadedFile::SPCFile(*data),
            ))));

            // SRCN = 0に対してパラメータ編集し、意図した値が設定されているか確認
            let _ = app.update(Message::SRCNMuteFlagToggled(0, true));
            test_param_field!(app, 0, mute, true);
            let _ = app.update(Message::SRCNMuteFlagToggled(0, false));
            test_param_field!(app, 0, mute, false);
            let _ = app.update(Message::ProgramSelected(0, Program::BrightAcoustic, None));
            test_param_field!(app, 0, program, Program::BrightAcoustic);
            let _ = app.update(Message::CenterNoteIntChanged(0, 0));
            let _ = app.update(Message::CenterNoteFractionChanged(0, 0.0));
            test_param_field!(app, 0, center_note, 0);
            let _ = app.update(Message::CenterNoteIntChanged(0, 127));
            let _ = app.update(Message::CenterNoteFractionChanged(0, 1.0));
            test_param_field!(app, 0, center_note, 0xFFFF);
            let _ = app.update(Message::NoteOnVelocityChanged(0, 1));
            test_param_field!(app, 0, noteon_velocity, 1);
            let _ = app.update(Message::PitchBendWidthChanged(0, 0));
            test_param_field!(app, 0, pitch_bend_width, 0);
            let _ = app.update(Message::PitchBendWidthChanged(0, 48));
            test_param_field!(app, 0, pitch_bend_width, 48);
            let _ = app.update(Message::EnablePitchBendFlagToggled(0, true));
            test_param_field!(app, 0, enable_pitch_bend, true);
            let _ = app.update(Message::EnablePitchBendFlagToggled(0, false));
            test_param_field!(app, 0, enable_pitch_bend, false);
            let _ = app.update(Message::AutoPanFlagToggled(0, true));
            test_param_field!(app, 0, auto_pan, true);
            let _ = app.update(Message::AutoPanFlagToggled(0, false));
            test_param_field!(app, 0, auto_pan, false);
            let _ = app.update(Message::FixedPanChanged(0, 0));
            test_param_field!(app, 0, fixed_pan, 0);
            let _ = app.update(Message::FixedPanChanged(0, 127));
            test_param_field!(app, 0, fixed_pan, 127);
            let _ = app.update(Message::AutoVolumeFlagToggled(0, true));
            test_param_field!(app, 0, auto_volume, true);
            let _ = app.update(Message::AutoVolumeFlagToggled(0, false));
            test_param_field!(app, 0, auto_volume, false);
            let _ = app.update(Message::FixedVolumeChanged(0, 0));
            test_param_field!(app, 0, fixed_volume, 0);
            let _ = app.update(Message::FixedVolumeChanged(0, 127));
            test_param_field!(app, 0, fixed_volume, 127);
            let _ = app.update(Message::EnvelopeAsExpressionFlagToggled(0, true));
            test_param_field!(app, 0, envelope_as_expression, true);
            let _ = app.update(Message::EnvelopeAsExpressionFlagToggled(0, false));
            test_param_field!(app, 0, envelope_as_expression, false);
            let _ = app.update(Message::EchoAsReverbFlagToggled(0, true));
            test_param_field!(app, 0, echo_as_reverb_send, true);
            let _ = app.update(Message::EchoAsReverbFlagToggled(0, false));
            test_param_field!(app, 0, echo_as_reverb_send, false);
        }

        Ok(())
    }

    #[test]
    fn configure_set_test() -> Result<(), Box<dyn std::error::Error>> {
        let test_files = ["./tests/data/forest_album_230125_spc_supermidipak/02_orphee.spc"];

        macro_rules! test_config_field(
            ($app:expr, $field:tt, $expect:expr) => {
                {
                    let config = $app.midi_output_configure.clone();
                    let config = config.read().unwrap();
                    assert_eq!(config.$field, $expect);
                }
            }
        );

        for file in test_files {
            let mut app = App::default();
            let data = Box::new(std::fs::read(&file)?);
            let _ = app.update(Message::FileOpened(Ok((
                file.into(),
                LoadedFile::SPCFile(*data),
            ))));

            // 意図した値が設定されているか確認
            let _ = app.update(Message::MIDIOutputTicksPerQuarterChanged(24));
            test_config_field!(app, ticks_per_quarter, 24);
            let _ = app.update(Message::MIDIOutputTicksPerQuarterChanged(960));
            test_config_field!(app, ticks_per_quarter, 960);
            let _ = app.update(Message::MIDIOutputUpdatePeriodChanged(0));
            test_config_field!(app, playback_parameter_update_period, 0);
            let _ = app.update(Message::MIDIOutputUpdatePeriodChanged(255));
            test_config_field!(app, playback_parameter_update_period, 255);
            let _ = app.update(Message::MIDIOutputDurationChanged(0));
            test_config_field!(app, output_duration_msec, 0);
            let _ = app.update(Message::MIDIOutputDurationChanged(u64::MAX));
            test_config_field!(app, output_duration_msec, u64::MAX);
        }

        Ok(())
    }
}
