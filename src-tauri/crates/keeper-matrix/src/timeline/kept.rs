//! Answers deleted while their thread is open (D-53). The SDK takes such a message out
//! of a thread's timeline: deleted, it says no thread any more. The room draws "Message
//! deleted" in its place, and so does the thread: its row stays as that, and what the
//! SDK says of its own list, by index, is said to the page of the list with those rows.

use keeper_core::vm::{TimelineItemVm, TimelineOp};

/// A deleted answer's row.
struct Row {
    /// How many of the SDK's items stand before it.
    after: usize,
    timestamp: i64,
    vm: TimelineItemVm,
}

/// The rows a thread's view keeps, in order, beside the SDK's `len` items.
#[derive(Default)]
pub(super) struct Kept {
    len: usize,
    rows: Vec<Row>,
}

fn time(vm: &TimelineItemVm) -> Option<i64> {
    match vm {
        TimelineItemVm::Message { timestamp, .. }
        | TimelineItemVm::Utd { timestamp, .. }
        | TimelineItemVm::Redacted { timestamp, .. } => Some(*timestamp),
        TimelineItemVm::Other { .. } => None,
    }
}

impl Kept {
    /// Where the page has the SDK's item `at`: behind every row that stands before it.
    fn place(&self, at: usize) -> usize {
        at + self.rows.iter().filter(|row| row.after <= at).count()
    }

    /// The SDK takes its item `at` out, and `vm` stays in its place.
    pub(super) fn keep(&mut self, at: usize, vm: TimelineItemVm) -> TimelineOp {
        let page = self.place(at);
        self.taken_out(at);
        let row = Row {
            after: at,
            timestamp: time(&vm).unwrap_or_default(),
            vm: vm.clone(),
        };
        self.rows.insert(page - at, row);
        TimelineOp::Set {
            index: page as u32,
            item: vm,
        }
    }

    /// [`Self::keep`] for the SDK's last item.
    pub(super) fn keep_last(&mut self, vm: TimelineItemVm) -> TimelineOp {
        self.keep(self.len.saturating_sub(1), vm)
    }

    fn taken_out(&mut self, at: usize) {
        self.len = self.len.saturating_sub(1);
        for row in self.rows.iter_mut().filter(|row| row.after > at) {
            row.after -= 1;
        }
    }

    /// `op` of the SDK's list as ops of the page's.
    pub(super) fn through(&mut self, op: TimelineOp) -> Vec<TimelineOp> {
        if self.rows.is_empty() {
            // Every room, and nearly every thread: one list, and each op as it is.
            self.len = match &op {
                TimelineOp::Append { items } => self.len + items.len(),
                TimelineOp::PushBack { .. }
                | TimelineOp::PushFront { .. }
                | TimelineOp::Insert { .. } => self.len + 1,
                TimelineOp::Remove { .. } | TimelineOp::PopFront | TimelineOp::PopBack => {
                    self.len.saturating_sub(1)
                }
                TimelineOp::Truncate { length } => self.len.min(*length as usize),
                TimelineOp::Set { .. } => self.len,
                TimelineOp::Clear => 0,
                TimelineOp::Reset { items } => items.len(),
            };
            return vec![op];
        }
        match op {
            TimelineOp::Append { items } => {
                let items = items.into_iter();
                items.map(|item| self.insert(self.len, item)).collect()
            }
            TimelineOp::PushBack { item } => vec![self.insert(self.len, item)],
            TimelineOp::PushFront { item } => vec![self.insert(0, item)],
            TimelineOp::Insert { index, item } => vec![self.insert(index as usize, item)],
            TimelineOp::Set { index, item } => vec![TimelineOp::Set {
                index: self.place(index as usize) as u32,
                item,
            }],
            TimelineOp::Remove { index } => vec![self.remove(index as usize)],
            TimelineOp::PopFront => vec![self.remove(0)],
            TimelineOp::PopBack => vec![self.remove(self.len.saturating_sub(1))],
            TimelineOp::Truncate { length } => {
                self.len = self.len.min(length as usize);
                let len = self.len;
                self.rows.retain(|row| row.after <= len);
                let length = (len + self.rows.len()) as u32;
                vec![TimelineOp::Truncate { length }]
            }
            TimelineOp::Clear => vec![self.reset(Vec::new())],
            TimelineOp::Reset { items } => vec![self.reset(items)],
        }
    }

    /// A new item goes before the rows at its place that are younger than it.
    fn insert(&mut self, at: usize, item: TimelineItemVm) -> TimelineOp {
        let when = time(&item);
        let mut page = at;
        for row in &mut self.rows {
            let older = when.is_none_or(|when| row.timestamp <= when);
            if row.after < at || (row.after == at && older) {
                page += 1;
            } else {
                row.after += 1;
            }
        }
        self.len += 1;
        TimelineOp::Insert {
            index: page as u32,
            item,
        }
    }

    fn remove(&mut self, at: usize) -> TimelineOp {
        let page = self.place(at);
        self.taken_out(at);
        TimelineOp::Remove { index: page as u32 }
    }

    /// The SDK's list is new: each row goes behind the last item not younger than it.
    fn reset(&mut self, items: Vec<TimelineItemVm>) -> TimelineOp {
        self.len = items.len();
        for row in &mut self.rows {
            let before = items
                .iter()
                .rposition(|item| time(item).is_some_and(|when| when <= row.timestamp));
            row.after = before.map_or(0, |at| at + 1);
        }
        self.rows.sort_by_key(|row| (row.after, row.timestamp));
        let mut all = Vec::with_capacity(items.len() + self.rows.len());
        let mut rows = self.rows.iter().peekable();
        for (at, item) in items.into_iter().enumerate() {
            while let Some(row) = rows.next_if(|row| row.after <= at) {
                all.push(row.vm.clone());
            }
            all.push(item);
        }
        all.extend(rows.map(|row| row.vm.clone()));
        TimelineOp::Reset { items: all }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(n: i64) -> TimelineItemVm {
        TimelineItemVm::Utd {
            key: format!("v1-{n}"),
            sender: "@ben:h".to_owned(),
            sender_display_name: None,
            timestamp: n,
        }
    }

    fn deleted(n: i64) -> TimelineItemVm {
        TimelineItemVm::Redacted {
            key: format!("v1-{n}"),
            sender: "@ben:h".to_owned(),
            sender_display_name: None,
            timestamp: n,
            send_state: None,
        }
    }

    /// `op` applied to a list as the page applies it.
    fn apply(list: &mut Vec<TimelineItemVm>, op: TimelineOp) {
        match op {
            TimelineOp::Append { items } => list.extend(items),
            TimelineOp::Clear => list.clear(),
            TimelineOp::PushFront { item } => list.insert(0, item),
            TimelineOp::PushBack { item } => list.push(item),
            TimelineOp::PopFront => drop(list.remove(0)),
            TimelineOp::PopBack => drop(list.pop()),
            TimelineOp::Insert { index, item } => list.insert(index as usize, item),
            TimelineOp::Set { index, item } => list[index as usize] = item,
            TimelineOp::Remove { index } => drop(list.remove(index as usize)),
            TimelineOp::Truncate { length } => list.truncate(length as usize),
            TimelineOp::Reset { items } => *list = items,
        }
    }

    /// Whatever the SDK does to its list, the page's is that list with the deleted rows,
    /// each once, among messages in the order of their time.
    #[test]
    fn the_page_has_the_sdks_list_and_the_rows_that_stay() {
        let mut seed = 7_u64;
        let mut next = |below: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) as usize % below
        };
        for _ in 0..300 {
            let mut kept = Kept::default();
            let (mut sdk, mut page, mut gone) = (Vec::new(), Vec::new(), Vec::new());
            let start: Vec<_> = (0..6).map(|n| said(n * 100 + 1_000)).collect();
            for op in kept.through(TimelineOp::Reset {
                items: start.clone(),
            }) {
                apply(&mut page, op);
            }
            sdk.extend(start);
            let (mut older, mut newer) = (900, 2_000);
            for _ in 0..40 {
                let len = sdk.len();
                let op = match next(9) {
                    0 if len > 1 => {
                        let at = next(len);
                        let n = time(&sdk[at]).expect("a time");
                        gone.push(n);
                        sdk.remove(at);
                        apply(&mut page, kept.keep(at, deleted(n)));
                        continue;
                    }
                    1 if len > 0 => TimelineOp::Remove {
                        index: next(len) as u32,
                    },
                    2 if len > 0 => {
                        let index = next(len);
                        let item = sdk[index].clone();
                        let index = index as u32;
                        TimelineOp::Set { index, item }
                    }
                    3 | 4 => {
                        older -= 10;
                        TimelineOp::PushFront { item: said(older) }
                    }
                    5 => {
                        newer += 20;
                        let items = vec![said(newer - 10), said(newer)];
                        TimelineOp::Append { items }
                    }
                    6 if len > 0 => TimelineOp::PopBack,
                    7 if next(6) == 0 => TimelineOp::Reset { items: sdk.clone() },
                    _ => {
                        newer += 10;
                        TimelineOp::PushBack { item: said(newer) }
                    }
                };
                for op in kept.through(op.clone()) {
                    apply(&mut page, op);
                }
                apply(&mut sdk, op);

                let is_gone = |vm: &&TimelineItemVm| matches!(vm, TimelineItemVm::Redacted { .. });
                let times = |list: &[&TimelineItemVm]| -> Vec<i64> {
                    list.iter().filter_map(|vm| time(vm)).collect()
                };
                let (rows, items): (Vec<_>, Vec<_>) = page.iter().partition(is_gone);
                assert_eq!(items, sdk.iter().collect::<Vec<_>>());
                let mut all = gone.clone();
                all.sort_unstable();
                assert_eq!(times(&rows), all);
                assert!(times(&page.iter().collect::<Vec<_>>()).is_sorted());
            }
        }
    }

    /// Without such a row every op goes through as it is: a room's stream is untouched.
    #[test]
    fn nothing_changes_where_no_row_stays() {
        let mut kept = Kept::default();
        for op in [
            TimelineOp::Reset {
                items: vec![said(1)],
            },
            TimelineOp::PushFront { item: said(0) },
            TimelineOp::PushBack { item: said(2) },
            TimelineOp::PopBack,
            TimelineOp::Clear,
        ] {
            assert_eq!(kept.through(op.clone()), [op]);
        }
        assert_eq!(kept.len, 0);
    }
}
