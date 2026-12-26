//! Marks around the text sit on the rows of the text layout, whatever the font
//! size, folds or scroll position, and leave the document alone.
use crate::{
    CurrentLine, Decorations, EditorSurface, LineChange, LineNote, STRIP_WIDTH, Shaper, Spotlight,
    StripLane, StripMark, SurfaceOutput, Typography,
};
use egui::{Color32, Context, Event, Id, Key, Modifiers, Pos2, RawInput, Rect, Shape, vec2};
use lumen_editor_core::{EditorBuffer, FoldRange, Selection};
use std::collections::BTreeSet;

const BAR: Color32 = Color32::from_rgb(1, 200, 3);
const NOTE: Color32 = Color32::from_rgb(9, 8, 200);
const VEIL: Color32 = Color32::from_rgba_premultiplied(4, 5, 6, 120);
const MARK: Color32 = Color32::from_rgb(200, 4, 90);
const SOURCE: &str = "one\nfn two() {\n    three();\n    four();\n}\nsix\nseven\n";

fn everything(line: usize) -> Decorations {
    Decorations {
        changes: vec![LineChange {
            lines: line..line + 1,
            color: BAR,
            removed: false,
        }],
        notes: vec![LineNote {
            line,
            text: "a note".into(),
            color: NOTE,
        }],
        strip: Some(vec![StripMark {
            lines: line..line + 1,
            color: MARK,
            lane: StripLane::Findings,
        }]),
        spotlight: Some(Spotlight {
            lines: line..line + 1,
            veil: VEIL,
        }),
        current_line: Some(CurrentLine {
            band: Color32::from_rgb(40, 30, 1),
            number: Color32::from_rgb(250, 200, 1),
        }),
    }
}

fn draw(
    surface: &mut EditorSurface,
    buffer: &mut EditorBuffer,
    ctx: &Context,
    events: Vec<Event>,
) -> (Vec<Shape>, SurfaceOutput) {
    let mut result = None;
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 250.0))),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                result = Some(surface.show(ui, Id::new("test_surface"), buffer));
            });
        },
    );
    let shapes = output.shapes.into_iter().map(|clipped| clipped.shape);
    (shapes.collect(), result.unwrap())
}

fn filled(shapes: &[Shape], color: Color32) -> Vec<Rect> {
    shapes
        .iter()
        .filter_map(|shape| match shape {
            Shape::Rect(rect) if rect.fill == color => Some(rect.rect),
            _ => None,
        })
        .collect()
}

fn note(shapes: &[Shape]) -> Option<Rect> {
    shapes.iter().find_map(|shape| match shape {
        Shape::Text(text) if text.fallback_color == NOTE => {
            Some(Rect::from_min_size(text.pos, text.galley.size()))
        }
        _ => None,
    })
}

fn row(output: &SurfaceOutput, line: usize) -> Rect {
    output.geometry.row_rects()[output.geometry.row_of_line(line).unwrap()]
}

fn assert_on_line(shapes: &[Shape], output: &SurfaceOutput, line: usize) {
    let rect = row(output, line);
    let bar = filled(shapes, BAR)[0];
    assert!((bar.top() - rect.top()).abs() < 0.1, "{bar:?} {rect:?}");
    assert!((bar.bottom() - rect.bottom()).abs() < 0.1);
    assert!(bar.right() <= output.gutter.right());
    let note = note(shapes).expect("note");
    assert!((note.center().y - rect.center().y).abs() < 1.0);
    let end = output.geometry.caret_rect(line_end(line)).left();
    assert!(note.left() > end + 10.0, "{note:?} touches text at {end}");
    // The veils on text and gutter leave the lit line alone.
    for veil in filled(shapes, VEIL) {
        assert!(veil.bottom() <= rect.top() + 0.1 || veil.top() >= rect.bottom() - 0.1);
    }
}

fn line_end(line: usize) -> usize {
    SOURCE
        .split('\n')
        .take(line)
        .map(|text| text.len() + 1)
        .sum::<usize>()
        - 1
}

#[test]
fn marks_stay_on_their_line_at_every_font_size_with_either_renderer() {
    for shaped in [false, true] {
        for size in [8.0, 11.0, 14.0, 20.0, 28.0] {
            let ctx = Context::default();
            let mut buffer = EditorBuffer::new(SOURCE.into());
            let mut surface = if shaped {
                EditorSurface::with_shaper(Shaper::default())
            } else {
                EditorSurface::default()
            };
            assert!(surface.set_typography(Typography {
                font_size: size,
                line_height: (size * 1.4).round(),
                ..Default::default()
            }));
            surface.set_decorations(everything(3));
            draw(&mut surface, &mut buffer, &ctx, vec![]);
            let (shapes, output) = draw(&mut surface, &mut buffer, &ctx, vec![]);
            assert_on_line(&shapes, &output, 3);
        }
    }
}

#[test]
fn marks_follow_their_line_past_a_fold_and_hidden_notes_disappear() {
    let ctx = Context::default();
    let mut buffer = EditorBuffer::new(SOURCE.into());
    let mut surface = EditorSurface::default();
    let folds = [FoldRange { header: 1, end: 4 }];
    surface.set_folding(SOURCE, &folds, &BTreeSet::from([1]), ">", "v");
    surface.set_decorations(everything(6));
    draw(&mut surface, &mut buffer, &ctx, vec![]);
    let (shapes, output) = draw(&mut surface, &mut buffer, &ctx, vec![]);
    assert_eq!(
        output.geometry.row_of_line(6),
        Some(2),
        "three lines hidden"
    );
    assert_on_line(&shapes, &output, 6);

    // A change inside the fold shows on its header; a note there has no place.
    surface.set_decorations(everything(3));
    let (shapes, output) = draw(&mut surface, &mut buffer, &ctx, vec![]);
    assert!(note(&shapes).is_none());
    assert_eq!(filled(&shapes, BAR)[0].top(), row(&output, 2).top());
}

#[test]
fn notes_scroll_sideways_with_their_line_while_bars_stay_in_the_gutter() {
    let ctx = Context::default();
    let text = format!("short\n{}\n", "wide ".repeat(300));
    let mut buffer = EditorBuffer::new(text);
    let mut surface = EditorSurface::default();
    surface.set_decorations(everything(1));
    draw(&mut surface, &mut buffer, &ctx, vec![]);
    let (before, _) = draw(&mut surface, &mut buffer, &ctx, vec![]);
    let scroll = vec![
        Event::PointerMoved(Pos2::new(200.0, 100.0)),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(-30.0, 0.0),
            modifiers: Modifiers::NONE,
        },
    ];
    draw(&mut surface, &mut buffer, &ctx, scroll);
    for _ in 0..10 {
        draw(&mut surface, &mut buffer, &ctx, vec![]);
    }
    let (after, output) = draw(&mut surface, &mut buffer, &ctx, vec![]);
    let (from, to) = (note(&before).unwrap(), note(&after).unwrap());
    assert!(to.left() < from.left() - 5.0, "{from:?} to {to:?}");
    assert_eq!(filled(&before, BAR), filled(&after, BAR));
    assert!(row(&output, 1).left() < output.text_clip.left());
}

#[test]
fn the_strip_keeps_its_place_beside_the_scrollbar_and_scrolls_on_click() {
    let ctx = Context::default();
    let mut buffer = EditorBuffer::new("line\n".repeat(400));
    let mut surface = EditorSurface::default();
    surface.set_decorations(everything(200));
    draw(&mut surface, &mut buffer, &ctx, vec![]);
    let (shapes, output) = draw(&mut surface, &mut buffer, &ctx, vec![]);
    let mark = filled(&shapes, MARK)[0];
    assert!(mark.left() > output.text_clip.right(), "{mark:?} over text");
    assert!(mark.width() < STRIP_WIDTH);
    let selections = buffer.selections().clone();
    let target = mark.center();
    for pressed in [true, false] {
        let press = vec![
            Event::PointerMoved(target),
            Event::PointerButton {
                pos: target,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ];
        draw(&mut surface, &mut buffer, &ctx, press);
    }
    let (_, output) = draw(&mut surface, &mut buffer, &ctx, vec![]);
    let shown = row(&output, 200);
    assert!(
        output
            .text_clip
            .contains(Pos2::new(100.0, shown.center().y))
    );
    assert_eq!(*buffer.selections(), selections, "the caret stays put");
}

#[test]
fn decorations_change_neither_layout_text_selection_nor_clipboard() {
    let run =
        |decorated: bool| {
            let ctx = Context::default();
            let mut buffer = EditorBuffer::new(SOURCE.into());
            buffer
                .set_selections(
                    vec![Selection {
                        anchor: 0,
                        head: 15,
                    }],
                    0,
                )
                .unwrap();
            let mut surface = EditorSurface::default();
            if decorated {
                let mut all = everything(2);
                all.strip = None;
                surface.set_decorations(all);
            }
            draw(&mut surface, &mut buffer, &ctx, vec![]);
            ctx.memory_mut(|memory| memory.request_focus(Id::new("test_surface")));
            let mut copied = Vec::new();
            for events in [
                vec![Event::Copy],
                vec![Event::Key {
                    key: Key::End,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                vec![Event::Text("x".into())],
            ] {
                let output = ctx.run(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 250.0))),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            surface.show(ui, Id::new("test_surface"), &mut buffer);
                        });
                    },
                );
                copied.extend(
                    output.platform_output.commands.into_iter().filter_map(
                        |command| match command {
                            egui::OutputCommand::CopyText(text) => Some(text),
                            _ => None,
                        },
                    ),
                );
            }
            let (_, output) = draw(&mut surface, &mut buffer, &ctx, vec![]);
            (
                copied,
                buffer.text().to_owned(),
                buffer.selections().clone(),
                output.geometry.row_rects(),
            )
        };
    let plain = run(false);
    assert_eq!(plain.0.len(), 1, "something was copied");
    assert_eq!(plain, run(true));
}
