//! Keep the first-seen order even when Windows moves the current session to the front.
//! Selection is by session identity, so two tabs from one app remain distinct.
pub(super) struct Sources<T> {
    items: Vec<T>,
    pub index: usize,
    manual: bool,
}

impl<T: PartialEq> Sources<T> {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            index: 0,
            manual: false,
        }
    }

    pub fn selected(&self) -> Option<&T> {
        self.items.get(self.index)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    // Windows can recreate all session objects on a list change. Match the
    // application first and only fetch track metadata for ambiguous tabs.
    pub fn update_by<A: PartialEq, K: PartialEq>(
        &mut self,
        incoming: Vec<T>,
        current: Option<&T>,
        app: impl Fn(&T) -> A,
        track: impl Fn(&T) -> Option<K>,
    ) -> bool {
        use std::cell::OnceCell;
        let old_apps: Vec<_> = self.items.iter().map(&app).collect();
        let new_apps: Vec<_> = incoming.iter().map(&app).collect();
        let old_keys = Vec::from_iter(self.items.iter().map(|_| OnceCell::new()));
        let new_keys = Vec::from_iter(incoming.iter().map(|_| OnceCell::new()));
        let key = |i: usize| new_keys[i].get_or_init(|| track(&incoming[i]));

        // Reserve exact matches first, then assign each old position at most once.
        let mut order: Vec<_> = incoming
            .iter()
            .map(|s| self.items.iter().position(|old| old == s))
            .collect();
        for (i, id) in new_apps.iter().enumerate() {
            if order[i].is_some() {
                continue;
            }
            let unique = old_apps.iter().filter(|a| *a == id).count() == 1
                && new_apps.iter().filter(|a| *a == id).count() == 1;
            order[i] = old_apps.iter().enumerate().position(|(j, old)| {
                old == id
                    && !order.contains(&Some(j))
                    && (unique
                        || (key(i).is_some()
                            && key(i) == old_keys[j].get_or_init(|| track(&self.items[j]))))
            });
        }

        let pinned = order
            .iter()
            .position(|&old| self.manual && old == Some(self.index));
        let target = pinned.or_else(|| {
            let current = current?;
            if let Some(i) = incoming.iter().position(|s| s == current) {
                return Some(i);
            }
            let id = app(current);
            let candidates: Vec<_> = (0..incoming.len()).filter(|&i| new_apps[i] == id).collect();
            if candidates.len() > 1 {
                let expected = track(current);
                if let Some(i) = candidates.iter().find(|&&i| key(i) == &expected) {
                    return Some(*i);
                }
            }
            candidates.first().copied()
        });
        let mut indexed: Vec<_> = incoming.into_iter().enumerate().collect();
        indexed.sort_by_key(|(i, _)| order[*i].unwrap_or(usize::MAX));
        let index = indexed
            .iter()
            .position(|(i, _)| Some(*i) == target)
            .unwrap_or(0);
        let changed = indexed.get(index).map_or(!self.items.is_empty(), |(i, _)| {
            order[*i] != Some(self.index)
        });
        self.index = index;
        self.manual = pinned.is_some() && indexed.len() > 1;
        self.items = indexed.into_iter().map(|(_, item)| item).collect();
        changed
    }

    pub fn step(&mut self, forward: bool) {
        let count = self.len();
        if count > 1 {
            self.index = (self.index + if forward { 1 } else { count - 1 }) % count;
            self.manual = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl<T: PartialEq + Copy> Sources<T> {
        fn update(&mut self, incoming: Vec<T>, current: Option<&T>) {
            self.update_by(incoming, current, |s| *s, |_| None::<()>);
        }
    }

    #[test]
    fn recreated_handles_match_tabs_and_drop_a_closed_selection() {
        let mut sources = Sources::new();
        let mut update = |list, current, pin| {
            let changed = sources.update_by(
                list,
                Some(&current),
                |s: &(u8, char, u8)| s.1,
                |s| Some(s.2),
            );
            if pin {
                sources.step(true);
            }
            (changed, sources.selected().unwrap().2)
        };
        assert_eq!(
            update(
                vec![(1, 'b', 1), (2, 'b', 2), (3, 'f', 3)],
                (4, 'b', 2),
                false
            ),
            (true, 2)
        );
        assert_eq!(
            update(
                vec![(5, 'b', 2), (6, 'b', 1), (7, 'f', 3)],
                (8, 'b', 1),
                true
            ),
            (true, 2)
        );
        assert_eq!(
            update(
                vec![(9, 'f', 3), (10, 'b', 2), (11, 'b', 1)],
                (12, 'f', 3),
                false
            ),
            (false, 2)
        );
        assert_eq!(
            update(vec![(13, 'b', 1), (14, 'f', 3)], (15, 'f', 3), false),
            (true, 3)
        );
    }

    #[test]
    fn follows_windows_until_switched_and_wraps_both_ways() {
        let mut sources = Sources::new();
        sources.update(vec![1, 2, 3], Some(&1));
        sources.update(vec![3, 1, 2], Some(&3));
        assert_eq!(sources.index, 2);
        sources.step(true);
        assert_eq!(sources.selected(), Some(&1));
        sources.step(false);
        assert_eq!(sources.selected(), Some(&3));
        sources.update(vec![2, 3, 4], Some(&2));
        assert_eq!((sources.index, sources.selected()), (1, Some(&3)));
        sources.update(vec![4, 2], Some(&4));
        assert_eq!(sources.selected(), Some(&4));
        sources.update(vec![4, 2], Some(&2));
        assert_eq!(sources.selected(), Some(&2));
    }

    #[test]
    fn distinct_sessions_from_one_app_and_return_to_auto() {
        let (a, b) = (("browser", 1), ("browser", 2));
        let mut sources = Sources::new();
        sources.update(vec![a, b], None);
        sources.step(true);
        sources.update(vec![b, a], Some(&a));
        assert_eq!(sources.selected(), Some(&b));
        sources.update(vec![b], Some(&b));
        sources.step(false);
        sources.update(vec![a, b], Some(&a));
        assert_eq!(sources.selected(), Some(&a));
        sources.update(vec![], None);
        sources.step(true);
        assert_eq!(sources.selected(), None);
    }
}
