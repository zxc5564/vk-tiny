//! Pure, unit-tested playback queue engine (manual queue + auto/shuffled queue + history).
//! Zero Win32 dependencies, O(1) virtual row lookup for 3,000+ track playlists.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueItemKind {
    Played,
    Current,
    Manual,
    Auto,
}

pub struct PlayQueue {
    /// Tracks explicitly queued by user via Right-Click (played first, FIFO).
    pub manual: Vec<usize>,
    /// Upcoming playback order (Fisher-Yates shuffled when `shuffle=true`, sequential otherwise).
    pub auto: Vec<usize>,
    /// Previously played track indices for Prev button (capped at 200).
    pub history: Vec<usize>,
    pub current: Option<usize>,
    rng_state: u64,
}

impl PlayQueue {
    pub fn new() -> Self {
        Self {
            manual: Vec::new(),
            auto: Vec::new(),
            history: Vec::new(),
            current: None,
            rng_state: fresh_entropy_seed(),
        }
    }

    pub fn clear_all(&mut self) {
        self.manual.clear();
        self.auto.clear();
        self.history.clear();
        self.current = None;
    }

    pub fn clear_for_playlist_change(&mut self) {
        self.manual.clear();
        self.auto.clear();
        self.history.clear();
        self.current = None;
    }

    /// Total rows displayed in the Queue panel: played history + current track + manual + auto.
    pub fn display_len(&self) -> usize {
        self.history.len() + usize::from(self.current.is_some()) + self.manual.len() + self.auto.len()
    }

    /// Display row index of the currently playing track inside the Queue panel.
    pub fn current_display_row(&self) -> Option<usize> {
        self.current.map(|_| self.history.len())
    }

    /// Returns `(track_idx, kind)` for a virtual row in the Queue panel.
    /// Order: finished tracks -> currently playing -> manually queued -> auto upcoming.
    pub fn display_item_at(&self, row: usize) -> Option<(usize, QueueItemKind)> {
        if row < self.history.len() {
            return Some((self.history[row], QueueItemKind::Played));
        }
        let mut urow = row - self.history.len();
        if let Some(cur) = self.current {
            if urow == 0 {
                return Some((cur, QueueItemKind::Current));
            }
            urow -= 1;
        }
        if urow < self.manual.len() {
            Some((self.manual[urow], QueueItemKind::Manual))
        } else {
            self.auto
                .get(urow - self.manual.len())
                .map(|&idx| (idx, QueueItemKind::Auto))
        }
    }

    pub fn peek_next(&self) -> Option<usize> {
        self.manual
            .first()
            .copied()
            .or_else(|| self.auto.first().copied())
    }

    /// Appends a track to the manual queue (duplicates allowed, accumulates in order right after current).
    pub fn add_manual(&mut self, track_idx: usize) {
        self.manual.push(track_idx);
    }

    /// Removes an item by its Queue panel row index. The currently playing row cannot be removed.
    /// Returns `Some(was_next_up)` if removed.
    pub fn remove_display_row(&mut self, row: usize) -> Option<bool> {
        if row < self.history.len() {
            self.history.remove(row);
            return Some(false);
        }
        let mut urow = row - self.history.len();
        if self.current.is_some() {
            if urow == 0 {
                return None;
            }
            urow -= 1;
        }
        if urow < self.manual.len() {
            self.manual.remove(urow);
            Some(urow == 0)
        } else {
            let auto_idx = urow - self.manual.len();
            if auto_idx < self.auto.len() {
                self.auto.remove(auto_idx);
                Some(self.manual.is_empty() && auto_idx == 0)
            } else {
                None
            }
        }
    }

    pub fn retain_in_bounds(&mut self, max_len: usize) {
        self.manual.retain(|&i| i < max_len);
        self.auto.retain(|&i| i < max_len);
        self.history.retain(|&i| i < max_len);
        if self.current.is_some_and(|c| c >= max_len) {
            self.current = None;
        }
    }

    pub fn rebuild_auto(&mut self, filtered: &[usize], shuffle: bool, exclude_current: Option<usize>) {
        self.auto.clear();
        if filtered.is_empty() {
            return;
        }

        if shuffle {
            self.auto.reserve(filtered.len());
            for &idx in filtered {
                if Some(idx) != exclude_current {
                    self.auto.push(idx);
                }
            }
            let n = self.auto.len();
            for i in (1..n).rev() {
                let j = (self.next_rand() as usize) % (i + 1);
                self.auto.swap(i, j);
            }
        } else if let Some(cur) = exclude_current {
            if let Some(pos) = filtered.iter().position(|&i| i == cur) {
                self.auto.extend_from_slice(&filtered[pos + 1..]);
                self.auto.extend_from_slice(&filtered[..pos]);
            } else {
                self.auto.extend_from_slice(filtered);
            }
        } else {
            self.auto.extend_from_slice(filtered);
        }
    }

    pub fn shuffle_all_start(&mut self, filtered: &[usize]) -> Option<usize> {
        if filtered.is_empty() {
            return None;
        }
        self.manual.clear();
        self.history.clear();
        self.rebuild_auto(filtered, true, None);
        if self.auto.is_empty() {
            return None;
        }
        let first = self.auto.remove(0);
        self.current = Some(first);
        Some(first)
    }

    pub fn select_from_list(&mut self, track_idx: usize, filtered: &[usize], shuffle: bool) {
        if let Some(prev) = self.current {
            if prev != track_idx {
                self.push_history(prev);
            }
        }
        self.current = Some(track_idx);
        self.rebuild_auto(filtered, shuffle, Some(track_idx));
    }

    pub fn jump_to_display_row(&mut self, row: usize) -> Option<usize> {
        if row < self.history.len() {
            let next = self.history.remove(row);
            let mut moved_back: Vec<usize> = self.history.drain(row..).collect();
            if let Some(prev) = self.current {
                moved_back.push(prev);
            }
            if !moved_back.is_empty() {
                moved_back.append(&mut self.auto);
                self.auto = moved_back;
            }
            self.current = Some(next);
            return Some(next);
        }
        let mut urow = row - self.history.len();
        if self.current.is_some() {
            if urow == 0 {
                return None;
            }
            urow -= 1;
        }
        let next = if urow < self.manual.len() {
            self.manual.remove(urow)
        } else {
            let auto_idx = urow - self.manual.len();
            if auto_idx < self.auto.len() {
                self.auto.remove(auto_idx)
            } else {
                return None;
            }
        };
        if let Some(prev) = self.current {
            self.push_history(prev);
        }
        self.current = Some(next);
        Some(next)
    }

    pub fn advance_next(
        &mut self,
        filtered: &[usize],
        shuffle: bool,
        repeat_one: bool,
        from_auto_end: bool,
    ) -> Option<usize> {
        if filtered.is_empty() && self.manual.is_empty() {
            return None;
        }
        if from_auto_end && repeat_one {
            if let Some(cur) = self.current {
                return Some(cur);
            }
        }
        if let Some(prev) = self.current {
            self.push_history(prev);
        }

        let next = if !self.manual.is_empty() {
            self.manual.remove(0)
        } else if !self.auto.is_empty() {
            self.auto.remove(0)
        } else {
            self.rebuild_auto(filtered, shuffle, None);
            if !self.auto.is_empty() {
                self.auto.remove(0)
            } else {
                return None;
            }
        };
        self.current = Some(next);
        Some(next)
    }

    pub fn step_prev(&mut self, filtered: &[usize], shuffle: bool) -> Option<usize> {
        if let Some(prev_idx) = self.history.pop() {
            if let Some(cur) = self.current {
                self.auto.insert(0, cur);
            }
            self.current = Some(prev_idx);
            return Some(prev_idx);
        }
        if filtered.is_empty() {
            return None;
        }
        let prev_row = match self.current {
            Some(cur) => match filtered.iter().position(|&i| i == cur) {
                Some(0) => filtered.len() - 1,
                Some(r) => r - 1,
                None => 0,
            },
            None => 0,
        };
        let prev_idx = filtered[prev_row];
        self.current = Some(prev_idx);
        self.rebuild_auto(filtered, shuffle, Some(prev_idx));
        Some(prev_idx)
    }

    fn push_history(&mut self, idx: usize) {
        self.history.push(idx);
        if self.history.len() > 200 {
            self.history.remove(0);
        }
    }

    fn next_rand(&mut self) -> u64 {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let mut z = self
            .rng_state
            .wrapping_add(0x9E3779B97F4A7C15)
            .wrapping_add(t);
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
    fn manual_queue_plays_before_auto_and_keeps_history() {
        let filtered = vec![0, 1, 2, 3, 4];
        let mut q = PlayQueue::new();
        q.select_from_list(0, &filtered, false);
        assert_eq!(q.auto, vec![1, 2, 3, 4]);

        q.add_manual(4);
        q.add_manual(4);
        q.add_manual(2);
        assert_eq!(q.display_len(), 8); // 0 played + 1 current + 3 manual + 4 auto
        assert_eq!(q.current_display_row(), Some(0));
        assert_eq!(q.display_item_at(0), Some((0, QueueItemKind::Current)));
        assert_eq!(q.display_item_at(1), Some((4, QueueItemKind::Manual)));
        assert_eq!(q.display_item_at(2), Some((4, QueueItemKind::Manual))); // duplicate kept
        assert_eq!(q.display_item_at(4), Some((1, QueueItemKind::Auto)));

        // Cannot remove currently playing row; remove first manual
        assert_eq!(q.remove_display_row(0), None);
        assert_eq!(q.remove_display_row(1), Some(true));
        assert_eq!(q.peek_next(), Some(4));

        // Next plays remaining manual items 4, 2, then auto item 1; finished tracks stay in history!
        assert_eq!(q.advance_next(&filtered, false, false, false), Some(4));
        assert_eq!(q.current_display_row(), Some(1));
        assert_eq!(q.display_item_at(0), Some((0, QueueItemKind::Played)));
        assert_eq!(q.display_item_at(1), Some((4, QueueItemKind::Current)));

        assert_eq!(q.advance_next(&filtered, false, false, false), Some(2));
        assert_eq!(q.advance_next(&filtered, false, false, false), Some(1));
        assert_eq!(q.current_display_row(), Some(3));
        assert_eq!(q.display_item_at(0), Some((0, QueueItemKind::Played)));
        assert_eq!(q.display_item_at(1), Some((4, QueueItemKind::Played)));
        assert_eq!(q.display_item_at(2), Some((2, QueueItemKind::Played)));
        assert_eq!(q.display_item_at(3), Some((1, QueueItemKind::Current)));

        // Prev steps back to 2 and puts 1 back at front of auto
        assert_eq!(q.step_prev(&filtered, false), Some(2));
        assert_eq!(q.current_display_row(), Some(2));
        assert_eq!(q.peek_next(), Some(1));

        // Jump back to finished track 0
        assert_eq!(q.jump_to_display_row(0), Some(0));
        assert_eq!(q.current_display_row(), Some(0));
        assert_eq!(q.display_item_at(0), Some((0, QueueItemKind::Current)));
        assert_eq!(q.peek_next(), Some(4));
    }

    #[test]
    fn shuffle_all_contains_all_tracks_without_duplicates() {
        let filtered: Vec<usize> = (0..50).collect();
        let mut q = PlayQueue::new();
        let first = q.shuffle_all_start(&filtered).unwrap();
        let mut seen = vec![first];
        seen.extend_from_slice(&q.auto);
        seen.sort_unstable();
        assert_eq!(seen, filtered);
    }
}
