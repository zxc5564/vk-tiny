//! Pure, unit-tested playback queue engine backed by a single ordered timeline.
//! - Zero Win32 dependencies, O(1) virtual row lookup for 3,000+ track playlists
//! - Clicking ANY track in the Queue NEVER reorders or moves it — just moves `current_pos`!
//! - Manual queue items (`is_manual=true`) accumulate right after current (duplicates allowed, FIFO)
//! - Memory: packed `u32` (4 bytes per track = ~12.8 KB for 3,200 tracks!)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueItemKind {
    Played,
    Current,
    Manual,
    Auto,
}

const MANUAL_BIT: u32 = 1 << 31;
const INDEX_MASK: u32 = !MANUAL_BIT;

/// Compact 4-byte packed queue entry (`track_idx: u31` + `is_manual: 1 bit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct QueueEntry(u32);

impl QueueEntry {
    #[inline]
    pub fn new(track_idx: usize, is_manual: bool) -> Self {
        let idx = (track_idx as u32) & INDEX_MASK;
        Self(if is_manual { idx | MANUAL_BIT } else { idx })
    }

    #[inline]
    pub fn track_idx(self) -> usize {
        (self.0 & INDEX_MASK) as usize
    }

    #[inline]
    pub fn is_manual(self) -> bool {
        (self.0 & MANUAL_BIT) != 0
    }

    #[inline]
    fn set_manual(&mut self, manual: bool) {
        if manual {
            self.0 |= MANUAL_BIT;
        } else {
            self.0 &= INDEX_MASK;
        }
    }

    #[inline]
    fn shift(&mut self, delta: usize) {
        let manual = self.is_manual();
        let next = self.track_idx().saturating_add(delta);
        *self = Self::new(next, manual);
    }
}

pub struct PlayQueue {
    /// Ordered playback timeline: played items, current item, manual items, auto items.
    entries: Vec<QueueEntry>,
    /// Index into `entries` of the currently playing track.
    current_pos: Option<usize>,
    /// Count of manual items strictly AFTER `current_pos` (displayed in `ОЧЕРЕДЬ (+N / total)`).
    upcoming_manual_count: usize,
    rng_state: u64,
}

impl PlayQueue {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            current_pos: None,
            upcoming_manual_count: 0,
            rng_state: fresh_entropy_seed(),
        }
    }

    pub fn clear_all(&mut self) {
        self.entries.clear();
        if self.entries.capacity() > 4096 {
            self.entries.shrink_to(1024);
        }
        self.current_pos = None;
        self.upcoming_manual_count = 0;
    }

    #[inline]
    pub fn current(&self) -> Option<usize> {
        self.current_pos
            .and_then(|p| self.entries.get(p).map(|e| e.track_idx()))
    }

    #[inline]
    pub fn manual_count(&self) -> usize {
        self.upcoming_manual_count
    }

    #[inline]
    pub fn has_manual(&self) -> bool {
        self.upcoming_manual_count > 0
    }

    /// Total rows displayed in the Queue panel.
    #[inline]
    pub fn display_len(&self) -> usize {
        self.entries.len()
    }

    pub fn export_entries(&self) -> (&[QueueEntry], Option<usize>) {
        (&self.entries, self.current_pos)
    }

    pub fn restore_entries(&mut self, entries: Vec<QueueEntry>, current_pos: Option<usize>) {
        self.entries = entries;
        self.current_pos = current_pos.filter(|&p| p < self.entries.len());
        self.recompute_manual_count();
    }

    /// Display row index of the currently playing track inside the Queue panel.
    #[inline]
    pub fn current_display_row(&self) -> Option<usize> {
        self.current_pos
    }

    /// First row index in the Queue panel that can be dragged/reordered (right after current).
    #[inline]
    pub fn upcoming_start_row(&self) -> usize {
        match self.current_pos {
            Some(p) => p + 1,
            None => 0,
        }
    }

    fn recompute_manual_count(&mut self) {
        let start = self.upcoming_start_row();
        self.upcoming_manual_count = self
            .entries
            .get(start..)
            .map(|slice| slice.iter().filter(|e| e.is_manual()).count())
            .unwrap_or(0);
    }

    /// Shifts all stored track indices by `delta` (used when prepending newly synced tracks).
    pub fn shift_indices(&mut self, delta: usize) {
        if delta == 0 {
            return;
        }
        for e in &mut self.entries {
            e.shift(delta);
        }
    }

    /// Atomically shifts existing indices by `delta` and prepends newly synced auto entries.
    pub fn prepend_synced_auto(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        self.shift_indices(count);
        self.prepend_new_auto(count);
    }

    /// Prepends newly synced track indices right before the upcoming auto items.
    pub fn prepend_new_auto(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        let insert_at = self.upcoming_insert_pos_after_manual();
        self.entries.splice(
            insert_at..insert_at,
            (0..count).map(|track_idx| QueueEntry::new(track_idx, false)),
        );
    }

    fn upcoming_insert_pos_after_manual(&self) -> usize {
        let mut pos = self.upcoming_start_row();
        while pos < self.entries.len() && self.entries[pos].is_manual() {
            pos += 1;
        }
        pos
    }

    /// Moves an upcoming queue row live to `to_row`.
    /// Returns `Some(next_up_changed)` if a move occurred.
    pub fn move_upcoming_row(&mut self, from_row: usize, to_row: usize) -> Option<bool> {
        let start = self.upcoming_start_row();
        let total = self.entries.len();
        if from_row < start || from_row >= total || total <= start + 1 {
            return None;
        }
        let target = to_row.clamp(start, total - 1);
        if from_row == target {
            return None;
        }

        let old_next = self.peek_next();
        let mut item = self.entries.remove(from_row);
        // Promote/demote cleanly when crossing the manual/auto boundary.
        let manual_end = self.upcoming_insert_pos_after_manual();
        let was_manual = item.is_manual();
        item.set_manual(target < manual_end || (was_manual && target <= manual_end));
        self.entries.insert(target, item);
        self.recompute_manual_count();

        Some(self.peek_next() != old_next)
    }

    /// Returns `(track_idx, kind)` for a virtual row in the Queue panel.
    pub fn display_item_at(&self, row: usize) -> Option<(usize, QueueItemKind)> {
        let e = self.entries.get(row)?;
        let kind = match self.current_pos {
            Some(cur) if row < cur => QueueItemKind::Played,
            Some(cur) if row == cur => QueueItemKind::Current,
            _ if e.is_manual() => QueueItemKind::Manual,
            _ => QueueItemKind::Auto,
        };
        Some((e.track_idx(), kind))
    }

    pub fn peek_next(&self) -> Option<usize> {
        self.entries
            .get(self.upcoming_start_row())
            .map(|e| e.track_idx())
    }

    /// Appends a track to the manual queue (duplicates allowed, accumulates in order right after current).
    pub fn add_manual(&mut self, track_idx: usize) {
        let insert_at = self.upcoming_insert_pos_after_manual();
        self.entries
            .insert(insert_at, QueueEntry::new(track_idx, true));
        self.upcoming_manual_count += 1;
    }

    /// Removes an item by its Queue panel row index. The currently playing row cannot be removed.
    /// Returns `Some(was_next_up)` if removed.
    pub fn remove_display_row(&mut self, row: usize) -> Option<bool> {
        if row >= self.entries.len() || self.current_pos == Some(row) {
            return None;
        }
        let next_row = self.upcoming_start_row();
        let removed = self.entries.remove(row);
        if let Some(ref mut cur) = self.current_pos {
            if row < *cur {
                *cur -= 1;
            } else if removed.is_manual() {
                self.upcoming_manual_count = self.upcoming_manual_count.saturating_sub(1);
            }
        } else if removed.is_manual() {
            self.upcoming_manual_count = self.upcoming_manual_count.saturating_sub(1);
        }
        Some(row == next_row)
    }

    pub fn retain_in_bounds(&mut self, max_len: usize) {
        let cur_pos = self.current_pos;
        let mut new_cur = None;
        let mut kept = Vec::with_capacity(self.entries.len());
        for (i, e) in self.entries.iter().copied().enumerate() {
            if e.track_idx() < max_len {
                if cur_pos == Some(i) {
                    new_cur = Some(kept.len());
                }
                kept.push(e);
            }
        }
        self.entries = kept;
        self.current_pos = new_cur;
        self.recompute_manual_count();
    }

    /// Rebuilds the auto upcoming portion (keeping played history, current, and ALL manual items intact).
    pub fn rebuild_auto(&mut self, filtered: &[usize], shuffle: bool, exclude_current: Option<usize>) {
        let keep_end = self.upcoming_insert_pos_after_manual();
        // Preserve any non-contiguous manual entries located after an auto item (e.g. after `step_prev`).
        let trailing_manual: Vec<QueueEntry> = self.entries[keep_end..]
            .iter()
            .copied()
            .filter(|e| e.is_manual())
            .collect();
        self.entries.truncate(keep_end);
        self.entries.extend(trailing_manual);

        if filtered.is_empty() {
            self.recompute_manual_count();
            return;
        }

        let cur = exclude_current.or_else(|| self.current());
        if shuffle {
            // Mix fresh entropy ONCE per shuffle instead of 3,200 SystemTime syscalls in a loop!
            self.rng_state ^= fresh_entropy_seed();
            let start = self.entries.len();
            self.entries.reserve(filtered.len());
            for &idx in filtered {
                if Some(idx) != cur {
                    self.entries.push(QueueEntry::new(idx, false));
                }
            }
            let n = self.entries.len() - start;
            for i in (1..n).rev() {
                let j = (self.next_rand() as usize) % (i + 1);
                self.entries.swap(start + i, start + j);
            }
        } else if let Some(c) = cur {
            if let Some(pos) = filtered.iter().position(|&i| i == c) {
                for &idx in &filtered[pos + 1..] {
                    self.entries.push(QueueEntry::new(idx, false));
                }
                for &idx in &filtered[..pos] {
                    self.entries.push(QueueEntry::new(idx, false));
                }
            } else {
                for &idx in filtered {
                    self.entries.push(QueueEntry::new(idx, false));
                }
            }
        } else {
            for &idx in filtered {
                self.entries.push(QueueEntry::new(idx, false));
            }
        }
        self.recompute_manual_count();
    }

    pub fn shuffle_all_start(&mut self, filtered: &[usize]) -> Option<usize> {
        if filtered.is_empty() {
            return None;
        }
        self.clear_all();
        self.rebuild_auto(filtered, true, None);
        if self.entries.is_empty() {
            return None;
        }
        self.current_pos = Some(0);
        self.recompute_manual_count();
        self.current()
    }

    /// Selects a track clicked in the main Tracks list, building a fresh upcoming queue.
    pub fn select_from_list(&mut self, track_idx: usize, filtered: &[usize], shuffle: bool) {
        self.entries.clear();
        let target_cap = filtered.len().saturating_add(1);
        if self.entries.capacity() > target_cap.saturating_mul(4).max(256) {
            self.entries.shrink_to(target_cap);
        }
        self.entries.push(QueueEntry::new(track_idx, false));
        self.current_pos = Some(0);
        self.upcoming_manual_count = 0;
        self.rebuild_auto(filtered, shuffle, Some(track_idx));
    }

    /// Jumps to `row` IN PLACE — NEVER reorders or moves ANY track in the Queue!
    pub fn jump_to_display_row(&mut self, row: usize) -> Option<usize> {
        if row >= self.entries.len() || self.current_pos == Some(row) {
            return None;
        }
        self.current_pos = Some(row);
        self.recompute_manual_count();
        Some(self.entries[row].track_idx())
    }

    pub fn advance_next(
        &mut self,
        filtered: &[usize],
        shuffle: bool,
        repeat_mode: crate::config::RepeatMode,
        from_auto_end: bool,
    ) -> Option<usize> {
        if self.entries.is_empty() && filtered.is_empty() {
            return None;
        }
        if from_auto_end && repeat_mode == crate::config::RepeatMode::One {
            if let Some(cur) = self.current() {
                return Some(cur);
            }
        }
        let next_pos = match self.current_pos {
            Some(p) => p + 1,
            None => 0,
        };
        if next_pos < self.entries.len() {
            self.current_pos = Some(next_pos);
            if self.entries[next_pos].is_manual() {
                self.upcoming_manual_count = self.upcoming_manual_count.saturating_sub(1);
            }
            return Some(self.entries[next_pos].track_idx());
        }

        // Reached end of queue: stop on auto-end when Repeat is Off
        if from_auto_end && repeat_mode == crate::config::RepeatMode::Off {
            return None;
        }

        // Repeat All (or manual Next): start a fresh cycle from filtered list
        if filtered.is_empty() {
            return None;
        }
        self.entries.clear();
        self.current_pos = None;
        self.rebuild_auto(filtered, shuffle, None);
        if self.entries.is_empty() {
            return None;
        }
        self.current_pos = Some(0);
        self.recompute_manual_count();
        self.current()
    }

    pub fn step_prev(&mut self, filtered: &[usize], shuffle: bool) -> Option<usize> {
        if let Some(p) = self.current_pos {
            if p > 0 {
                self.current_pos = Some(p - 1);
                self.recompute_manual_count();
                return Some(self.entries[p - 1].track_idx());
            }
        }
        if filtered.is_empty() {
            return None;
        }
        let prev_row = match self.current() {
            Some(cur) => match filtered.iter().position(|&i| i == cur) {
                Some(0) => filtered.len() - 1,
                Some(r) => r - 1,
                None => 0,
            },
            None => 0,
        };
        let prev_idx = filtered[prev_row];
        self.select_from_list(prev_idx, filtered, shuffle);
        Some(prev_idx)
    }

    /// Pure SplitMix64 generator (full 2^64 period, 0 syscalls per swap).
    #[inline]
    fn next_rand(&mut self) -> u64 {
        let mut z = self.rng_state.wrapping_add(0x9E3779B97F4A7C15);
        self.rng_state = z;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^ (z >> 31)
    }
}

fn fresh_entropy_seed() -> u64 {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0xCAFEBABE12345678);
    let pid = std::process::id() as u64;
    let mut z = t ^ pid.wrapping_mul(0x9E3779B97F4A7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_queue_plays_before_auto_and_jump_stays_in_place() {
        let filtered = vec![0, 1, 2, 3, 4];
        let mut q = PlayQueue::new();
        q.select_from_list(0, &filtered, false);
        assert_eq!(q.display_len(), 5);

        q.add_manual(4);
        q.add_manual(4);
        q.add_manual(2);
        assert_eq!(q.display_len(), 8); // cur(0), M(4), M(4), M(2), A(1), A(2), A(3), A(4)
        assert_eq!(q.manual_count(), 3);
        assert_eq!(q.current_display_row(), Some(0));
        assert_eq!(q.display_item_at(0), Some((0, QueueItemKind::Current)));
        assert_eq!(q.display_item_at(1), Some((4, QueueItemKind::Manual)));
        assert_eq!(q.display_item_at(2), Some((4, QueueItemKind::Manual))); // duplicate kept
        assert_eq!(q.display_item_at(4), Some((1, QueueItemKind::Auto)));

        // Cannot remove currently playing row; remove first manual
        assert_eq!(q.remove_display_row(0), None);
        assert_eq!(q.remove_display_row(1), Some(true));
        assert_eq!(q.manual_count(), 2);
        assert_eq!(q.peek_next(), Some(4));

        // Clicking row 5 (auto track 3) MUST NOT reorder the queue!
        // Snapshot order before jump: [0, 4, 2, 1, 2, 3, 4]
        let order_before: Vec<_> = (0..q.display_len())
            .map(|r| q.display_item_at(r).unwrap().0)
            .collect();
        assert_eq!(q.jump_to_display_row(5), Some(3));
        let order_after: Vec<_> = (0..q.display_len())
            .map(|r| q.display_item_at(r).unwrap().0)
            .collect();
        assert_eq!(order_before, order_after);
        assert_eq!(q.current_display_row(), Some(5));
        assert_eq!(q.display_item_at(0), Some((0, QueueItemKind::Played)));
        assert_eq!(q.display_item_at(4), Some((2, QueueItemKind::Played)));
        assert_eq!(q.display_item_at(5), Some((3, QueueItemKind::Current)));
        assert_eq!(q.display_item_at(6), Some((4, QueueItemKind::Auto)));

        // Prev moves back in-place to row 4
        assert_eq!(q.step_prev(&filtered, false), Some(2));
        assert_eq!(q.current_display_row(), Some(4));
        assert_eq!(q.peek_next(), Some(3));

        // Next advances in-place to row 5
        assert_eq!(
            q.advance_next(&filtered, false, crate::config::RepeatMode::Off, false),
            Some(3)
        );
        assert_eq!(q.current_display_row(), Some(5));
    }

    #[test]
    fn shuffle_all_contains_all_tracks_without_duplicates() {
        let filtered: Vec<usize> = (0..50).collect();
        let mut q = PlayQueue::new();
        let first = q.shuffle_all_start(&filtered).unwrap();
        let mut seen: Vec<usize> = (0..q.display_len())
            .map(|r| q.display_item_at(r).unwrap().0)
            .collect();
        assert_eq!(seen[0], first);
        seen.sort_unstable();
        assert_eq!(seen, filtered);
    }

    #[test]
    fn drag_reorder_and_shift_indices_work() {
        let filtered = vec![0, 1, 2, 3, 4];
        let mut q = PlayQueue::new();
        q.select_from_list(0, &filtered, false); // row 0=cur(0), rows 1..=4 auto(1,2,3,4)
        q.add_manual(4); // row 1=manual(4), rows 2..=5 auto(1,2,3,4)

        // Move auto row 4 (track 3) up to row 1 (front of manual)
        assert_eq!(q.move_upcoming_row(4, 1), Some(true));
        assert_eq!(q.peek_next(), Some(3));
        assert_eq!(q.manual_count(), 2);

        // Move manual row 1 (track 3) down to row 3 (into auto zone)
        assert_eq!(q.move_upcoming_row(1, 3), Some(true));
        assert_eq!(q.peek_next(), Some(4));

        // Cannot drag currently playing row 0
        assert_eq!(q.move_upcoming_row(0, 2), None);

        // Shift indices when 2 new tracks are prepended
        q.shift_indices(2);
        assert_eq!(q.current(), Some(2));
        assert_eq!(q.peek_next(), Some(6));
    }

    #[test]
    fn prepend_synced_auto_shifts_and_rebuild_preserves_trailing_manual() {
        let filtered = vec![0, 1, 2, 3];
        let mut q = PlayQueue::new();
        q.select_from_list(0, &filtered, false);
        q.add_manual(3); // [cur(0), M(3), A(1), A(2), A(3)]
        q.prepend_synced_auto(2);
        // Existing cur(0) shifts to 2, manual(3) shifts to 5, new tracks 0,1 sit after manual
        assert_eq!(q.current(), Some(2));
        assert_eq!(q.peek_next(), Some(5));
        assert_eq!(q.display_item_at(2), Some((0, QueueItemKind::Auto)));
        assert_eq!(q.display_item_at(3), Some((1, QueueItemKind::Auto)));

        // Non-contiguous manual item survives rebuild_auto
        let mut q2 = PlayQueue::new();
        q2.select_from_list(0, &filtered, false); // [cur(0), A(1), A(2), A(3)]
        assert_eq!(
            q2.advance_next(&filtered, false, crate::config::RepeatMode::Off, false),
            Some(1)
        ); // [P(0), cur(1), A(2), A(3)]
        q2.add_manual(3); // [P(0), cur(1), M(3), A(2), A(3)]
        assert_eq!(q2.step_prev(&filtered, false), Some(0)); // [cur(0), A(1), M(3), A(2), A(3)]
        q2.rebuild_auto(&filtered, false, Some(0));
        assert_eq!(q2.manual_count(), 1);
    }

    #[test]
    fn repeat_modes_off_all_one() {
        use crate::config::RepeatMode;
        let filtered = vec![0, 1, 2];
        let mut q = PlayQueue::new();
        q.select_from_list(2, &filtered, false); // [cur(2), A(0), A(1)]
        assert_eq!(q.advance_next(&filtered, false, RepeatMode::Off, true), Some(0));
        assert_eq!(q.advance_next(&filtered, false, RepeatMode::Off, true), Some(1));
        // Auto-end with RepeatMode::Off stops at end of queue
        assert_eq!(q.advance_next(&filtered, false, RepeatMode::Off, true), None);
        // Auto-end with RepeatMode::One repeats current track
        assert_eq!(q.advance_next(&filtered, false, RepeatMode::One, true), Some(1));
        // Auto-end with RepeatMode::All restarts from beginning of queue/list
        assert_eq!(q.advance_next(&filtered, false, RepeatMode::All, true), Some(0));
        assert_eq!(q.current_display_row(), Some(0));
        // Manual Next wraps even when RepeatMode::Off
        q.select_from_list(2, &filtered, false);
        assert_eq!(q.advance_next(&filtered, false, RepeatMode::Off, false), Some(0));
        assert_eq!(q.advance_next(&filtered, false, RepeatMode::Off, false), Some(1));
        assert_eq!(q.advance_next(&filtered, false, RepeatMode::Off, false), Some(0));
    }
}
