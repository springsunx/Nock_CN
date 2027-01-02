//! Feature actions kept separate from the window, timers and input machinery.
use super::*;

impl App {
    pub(super) fn media_action(&mut self, act: Act, x: f32) {
        match act {
            Act::PrevSource | Act::NextSource => {
                if self.mstate.source_count > 1 {
                    self.pending_media_tab = None;
                    let _ = self.media.tx.send(Cmd::SwitchSource {
                        forward: act == Act::NextSource,
                    });
                }
            }
            Act::PlayPause => {
                let _ = self.media.tx.send(Cmd::SetPlaying {
                    play: !self.mstate.button_playing(),
                    source_gen: self.mstate.source_gen,
                    track_gen: self.mstate.track_gen,
                });
            }
            Act::Prev | Act::Next => {
                self.pending_media_tab = None;
                let forward = act == Act::Next;
                self.begin_skip(forward);
                let command = if self.mstate.audiobook.is_some() {
                    Cmd::Chapter {
                        forward,
                        track_gen: self.mstate.track_gen,
                    }
                } else if forward {
                    Cmd::Next(self.mstate.source_gen)
                } else {
                    Cmd::Prev(self.mstate.source_gen)
                };
                let _ = self.media.tx.send(command);
            }
            Act::JumpBackward | Act::JumpForward => {
                if self.mstate.audiobook.is_some() {
                    let _ = self.media.tx.send(Cmd::Jump {
                        forward: act == Act::JumpForward,
                        track_gen: self.mstate.track_gen,
                    });
                }
            }
            Act::Seek => {
                if let Some(rect) = self.rect_of(Act::Seek) {
                    self.start_drag(
                        Drag::Seek {
                            rect,
                            track_gen: self.mstate.track_gen,
                        },
                        x,
                    );
                }
            }
            Act::SeekUnavailable => {}
            Act::MediaVolume => {
                let player = self.native_volume.is_some();
                if let Some(rect) = self
                    .rect_of(Act::MediaVolume)
                    .filter(|_| player || self.media_audio.is_some())
                {
                    self.start_drag(Drag::MediaVolume { rect, player }, x);
                }
            }
            Act::MediaMute => {
                if let Some(volume) = self.native_volume.as_mut() {
                    volume.muted = !volume.muted;
                    self.player_volume.set_mute(volume.muted);
                } else if let Some(audio) = &self.media_audio {
                    if let Some((_, muted)) = audio.state() {
                        audio.set_mute(!muted);
                    }
                    self.media_volume = audio.state();
                }
            }
            _ => unreachable!("action routed to the wrong feature"),
        }
    }

    pub(super) fn clipboard_action(&mut self, act: Act, _x: f32) {
        match act {
            Act::ClipCategory(kind) => {
                self.clip_category = kind;
                self.clip_scroll = 0;
                self.hot = None;
            }
            Act::ClipLimit => self.edit_clip_limit(),
            Act::ClipSave(i) => self.save_clip_png(i),
            Act::ClipLocate(i) => self.locate_clip(i),
            Act::ClipOpenLink(i) => self.open_clip_link(i),
            Act::PicturePreview(i) => self.preview_picture(i),
            Act::Capture(full) => self.capture_screen(full),
            Act::ClipItem(i) => {
                let item = self.clip_view().get(i).map(|(t, p)| (t.to_string(), *p));
                if let Some((t, pinned)) = item {
                    self.paste_clip(t, pinned);
                }
            }
            Act::ClipPin(i) | Act::ClipDel(i) => {
                let item = self
                    .clip_view()
                    .get(i)
                    .map(|(t, pinned)| (t.to_string(), *pinned));
                if let Some((text, pinned)) = item {
                    let toggle = matches!(act, Act::ClipPin(_));
                    if !pinned && toggle && self.pins.len() >= 20 {
                        crate::extras::notify(self.hwnd, "最多可固定 20 项，请先取消其他固定项");
                        return;
                    }
                    if !pinned && toggle && !self.pin_picture(&text) {
                        crate::extras::notify(
                            self.hwnd,
                            "图片未固定，请检查磁盘空间或取消其他固定图片",
                        );
                        return;
                    }
                    if pinned {
                        self.unpin_picture(&text);
                    }
                    if !toggle {
                        if let Some(paths) = file_paths(&text) {
                            self.clip_icons.get_mut().remove(&paths[0]);
                        }
                    }
                    if pinned {
                        self.pins.retain(|p| *p != text);
                        if toggle {
                            self.clips.insert(0, text);
                        }
                    } else {
                        self.clips.retain(|c| *c != text);
                        if toggle {
                            self.pins.insert(0, text);
                        }
                    }
                    if pinned || toggle {
                        store::save_pins(&self.pins);
                    }
                    self.trim_clips();
                    self.persist_history(None);
                    self.clip_scroll = self
                        .clip_scroll
                        .min(self.clip_view().len().saturating_sub(CLIP_ROWS));
                    self.hot = None;
                }
            }
            Act::ClipSearch => {
                self.start_entry();
                if self.entering.is_some() {
                    self.entry_search = true;
                    self.entering = Some(self.clip_filter.encode_utf16().collect());
                }
            }
            Act::ClipSearchClear => {
                self.clip_filter.clear();
                self.clip_scroll = 0;
            }
            Act::ClipClear => self.clear_clip_view(),
            _ => unreachable!("action routed to the wrong feature"),
        }
    }

    pub(super) fn task_action(&mut self, act: Act, _x: f32) {
        match act {
            Act::TimerPreset(mins) => {
                self.timer_todo = None;
                self.break_mode = false;
                self.timer_total_s = mins * 60;
                self.timer_left_ms = mins as i64 * 60_000;
                self.timer_start = Some(Instant::now());
                self.after_timer_change();
            }
            Act::TimerToggle => {
                if self.timer_running() {
                    self.timer_left_ms = self.timer_remaining_ms();
                    self.timer_start = None;
                } else {
                    if self.timer_left_ms <= 0 {
                        self.timer_left_ms = self.timer_total_s as i64 * 1000;
                    }
                    self.timer_start = Some(Instant::now());
                }
                self.after_timer_change();
            }
            Act::TimerReset => {
                self.timer_todo = None;
                self.break_mode = false;
                self.timer_total_s = self.cycle_focus_s;
                self.timer_start = None;
                self.timer_left_ms = self.timer_total_s as i64 * 1000;
                self.after_timer_change();
            }
            Act::TodoToggle(i) => {
                if let Some(t) = self.todos.get_mut(i) {
                    t.done = !t.done;
                    if t.done {
                        t.schedule.completed(crate::cal::now().0);
                        self.done_today += 1;
                    } else {
                        self.done_today = self.done_today.saturating_sub(1);
                    }
                    store::save_todos(&self.todos);
                    store::save_focus_today(self.focus_today, self.done_today);
                    self.todo_row = self.todo_row.min(self.todo_max());
                }
            }
            Act::TodoFocus(i) => {
                if self.todos.get(i).is_some_and(|t| !t.done) {
                    self.timer_todo = Some(i);
                    self.break_mode = false;
                    self.cycle_focus_s = 25 * 60;
                    self.timer_total_s = 25 * 60;
                    self.timer_left_ms = 25 * 60_000;
                    self.timer_start = Some(Instant::now());
                    self.after_timer_change();
                    if self.entering.is_none() && Page::Today.visible(self.cfg.hidden_tabs) {
                        self.select_page(Page::Today);
                    }
                }
            }
            Act::TodoDel(i) => {
                if i < self.todos.len() {
                    self.todo_undo = Some((i, self.todos.remove(i)));
                    self.todo_row = self.todo_row.min(self.todo_max());
                    self.timer_todo = match self.timer_todo {
                        Some(active) if active == i => None,
                        Some(active) if active > i => Some(active - 1),
                        other => other,
                    };
                    store::save_todos(&self.todos);
                }
            }
            _ => unreachable!("action routed to the wrong feature"),
        }
    }

    pub(super) fn shelf_action(&mut self, act: Act, _x: f32) {
        match act {
            Act::ShelfItem(i) => self.select_shelf_item(i, false, false),
            Act::ShelfPin(i) => {
                if self.shelf_folders.is_empty() {
                    if let Some(path) = self.shelf.get(i) {
                        if !self.shelf_pins.remove(path) {
                            self.shelf_pins.insert(path.clone());
                        }
                        self.hot = None;
                        self.shelf_row = 0;
                        self.shelf_changed();
                    }
                }
            }
            Act::ShelfDel(i) => self.shelf_remove(&[i]),
            Act::ShelfClear => {
                if self.shelf_folders.is_empty() {
                    let items: Vec<_> = self
                        .shelf
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| !self.shelf_pins.contains(*p))
                        .map(|(i, _)| i)
                        .collect();
                    self.shelf_remove(&items);
                }
            }
            Act::ShelfAdd => self.open_shelf_picker(),
            Act::ShelfOpenMode => {
                self.cfg.shelf_double_click = !self.cfg.shelf_double_click;
                store::save_config(&self.cfg);
            }
            Act::ShelfFolderMode(in_panel) => {
                self.cfg.shelf_browse_folders = in_panel;
                store::save_config(&self.cfg);
            }
            Act::ShelfBack => self.show_shelf_level(self.shelf_folders.len().saturating_sub(1)),
            Act::ShelfRoot => self.show_shelf_level(0),
            Act::ShelfSearch => {
                if !self.entry_search {
                    self.finish_entry(false, false);
                    self.start_entry();
                    self.entry_search = true;
                    self.entering = Some(self.shelf_filter.encode_utf16().collect());
                }
            }
            Act::ShelfSearchClear => self.set_shelf_filter(String::new()),
            _ => unreachable!("action routed to the wrong feature"),
        }
    }
}
