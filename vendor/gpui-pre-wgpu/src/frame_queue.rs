// HERDR: a DMA-BUF producer can finish two frames between display ticks.
// Preserve the first for the next draw. If the producer gets further ahead,
// coalesce into the newer slot. Only the producer can advance the tail.
#[derive(Default)]
pub(super) struct FrameQueue {
    pub(super) spare_is_latest: bool,
    pending: u8,
}

impl FrameQueue {
    pub(super) fn target(&self, large: bool) -> bool {
        self.spare_is_latest ^ (large && self.pending == 1)
    }

    pub(super) fn submit(&mut self, spare: bool) {
        if spare != self.spare_is_latest {
            self.pending += 1;
            self.spare_is_latest = spare;
        } else {
            self.pending = self.pending.max(1);
        }
    }

    pub(super) fn present(&mut self) -> bool {
        let spare = self.spare_is_latest ^ (self.pending == 2);
        self.pending = self.pending.saturating_sub(1);
        spare
    }
}

#[cfg(test)]
mod tests {
    use super::FrameQueue;

    #[test]
    fn burst_keeps_first_and_latest_then_reuses_the_displayed_slot() {
        let mut q = FrameQueue::default();
        assert!(!q.target(true));
        q.submit(false);
        assert!(!q.target(false));
        assert!(q.target(true));
        q.submit(true);
        assert!(q.target(true));
        q.submit(true);
        assert!(!q.present());
        assert!(q.present());
        assert!(q.present());
        assert!(q.target(true));
    }

    #[test]
    fn presentation_during_import_does_not_replay_the_previous_frame() {
        let mut q = FrameQueue::default();
        q.submit(false);
        let spare = q.target(true);
        assert!(!q.present());
        q.submit(spare);
        assert!(q.present());
        q.submit(true);
        assert!(!q.target(true));
        q.submit(false);
        assert!(q.present());
        assert!(!q.present());
    }
}
