use crate::types::*;
use crate::Message;
use iced::widget::{button, column, row, scrollable, text, tooltip, Column};
use iced::{alignment, Element, Length};
use iced_aw::number_input;
use std::sync::{Arc, RwLock};

#[derive(Debug)]
pub struct BPMEditWindow {
    title: String,
    midi_output_configure: Arc<RwLock<MIDIOutputConfigure>>,
}

impl SPC2MIDI2Window for BPMEditWindow {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn view(&self) -> Element<'_, Message> {
        let midi_config = self.midi_output_configure.read().unwrap();

        let status_list: Vec<_> = midi_config
            .beats_per_minutes
            .iter()
            .enumerate()
            .map(|(index, (begin_nanosec, bpm))| {
                let prev_time = if index == 0 {
                    0
                } else {
                    midi_config.beats_per_minutes[index - 1].0
                };
                row![
                    number_input(
                        &((*begin_nanosec as f64) / 1e9),
                        if index == 0 {
                            0.0..=0.0
                        } else {
                            (prev_time as f64) / 1e9
                                ..=(midi_config.output_duration_msec as f64) / 1e3
                        },
                        move |sec| Message::BPMBeginTimeChangedInList(
                            index,
                            ((sec as f64) * 1e9).round() as u64
                        )
                    )
                    .step(0.01)
                    .width(Length::FillPortion(5)),
                    text(format!(
                        "{:.3}",
                        (*begin_nanosec as f64) * (*bpm as f64) / (60.0 * 1e9)
                    ))
                    .width(Length::FillPortion(4))
                    .align_x(alignment::Alignment::Start),
                    number_input(
                        bpm,
                        (MIN_BEATS_PER_MINUTE as f32)..=(MAX_BEATS_PER_MINUTE as f32),
                        move |bpm| Message::BPMChangedInList(index, bpm)
                    )
                    .step(BPM_RESOLUTION)
                    .width(Length::FillPortion(5)),
                    row![
                        tooltip(
                            button("▼").on_press_with(move || {
                                Message::ReceivedBPMHalfButtonClickedInList(index)
                            }),
                            "Half BPM",
                            tooltip::Position::Top,
                        ),
                        tooltip(
                            button("▲").on_press_with(move || {
                                Message::ReceivedBPMDoubleButtonClickedInList(index)
                            }),
                            "Double BPM",
                            tooltip::Position::Top,
                        ),
                        tooltip(
                            button("+")
                                .on_press_with(move || Message::InsertNewBPMAddToList(index)),
                            "Insert New BPM",
                            tooltip::Position::Top,
                        ),
                        tooltip(
                            button("-").on_press_with(move || Message::RemoveBPMFromList(index)),
                            "Remove BPM",
                            tooltip::Position::Top,
                        ),
                    ]
                    .spacing(5)
                    .width(Length::FillPortion(6)),
                ]
                .spacing(10)
                .width(Length::Fill)
                .align_y(alignment::Alignment::Center)
                .into()
            })
            .collect();

        // インデックス
        let index = row![
            text("Start (sec)")
                .width(Length::FillPortion(5))
                .align_x(alignment::Alignment::Start),
            text("Beat Position")
                .width(Length::FillPortion(4))
                .align_x(alignment::Alignment::Start),
            text("Tempo (BPM)")
                .width(Length::FillPortion(5))
                .align_x(alignment::Alignment::Start),
            text("")
                .width(Length::FillPortion(6))
                .align_x(alignment::Alignment::Start),
        ]
        .spacing(10)
        .width(Length::Fill)
        .align_y(alignment::Alignment::Center);

        let controller = row![
            tooltip(
                button("Estimate Change Points")
                    .on_press(Message::ReceivedBPMChangePointAnalyzeRequest),
                "Analyzing Points with Channel Mute",
                tooltip::Position::Top,
            ),
            tooltip(
                button("Re-analyze BPM").on_press(Message::ReceivedBPMAnalyzeRequest),
                "Analyzing BPM with Channel Mute",
                tooltip::Position::Top,
            ),
        ]
        .spacing(10)
        .width(Length::Fill)
        .align_y(alignment::Alignment::Center);

        column![
            index.height(Length::FillPortion(1)),
            scrollable(Column::from_vec(status_list).spacing(5).width(Length::Fill))
                .height(Length::FillPortion(5)),
            controller.height(Length::FillPortion(1))
        ]
        .into()
    }
}

impl BPMEditWindow {
    pub fn new(title: String, midi_output_configure: Arc<RwLock<MIDIOutputConfigure>>) -> Self {
        Self {
            title: title,
            midi_output_configure: midi_output_configure,
        }
    }
}
