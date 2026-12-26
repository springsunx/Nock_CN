use super::*;

impl App {
    pub(crate) fn sync_lyrics(&mut self) {
        let changed = self.lyrics.sync(
            self.hwnd,
            &self.mstate,
            self.cfg.lyrics_enabled && self.cfg.top_bar,
            &self.cfg.lyrics_sources,
            self.cfg.lyrics_script,
        );
        self.update_lyrics();
        if changed {
            self.render_bar();
        }
    }
    pub(crate) fn update_lyrics(&mut self) {
        self.kill_timer(crate::lyrics::TIMER);
        let (changed, next) = self.lyrics.update(&self.mstate, sys::filetime_now());
        if self.cfg.lyrics_enabled && self.bar_visible() {
            if let Some(ms) = next {
                self.set_timer(crate::lyrics::TIMER, ms);
            }
        }
        if changed {
            self.render_bar();
        }
    }
    pub(crate) fn on_lyrics_ready(&mut self) {
        self.lyrics.poll();
        self.update_lyrics();
        if self.expanded && self.page == Page::Media {
            self.render();
        }
    }
    pub(crate) fn toggle_lyrics(&mut self) {
        if !self.cfg.top_bar {
            return;
        }
        self.cfg.lyrics_enabled = !self.cfg.lyrics_enabled;
        store::save_config(&self.cfg);
        self.sync_lyrics();
        self.render_bar();
        self.render();
    }
    pub(crate) fn reload_lyrics(&mut self) {
        self.lyrics.reload();
        self.sync_lyrics();
        self.render_bar();
        self.render();
    }
    pub(crate) fn next_lyrics(&mut self) {
        if self.cfg.top_bar
            && self.cfg.lyrics_enabled
            && self.mstate.has_session
            && self.lyrics.next_choice()
        {
            self.update_lyrics();
            self.render_bar();
            self.render();
        }
    }
}
