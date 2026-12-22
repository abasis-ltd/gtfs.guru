//! Running a check over many items in parallel with notices in item order.

use crate::NoticeContainer;

/// Calls `check` on every item, spread over the rayon pool when there is one.
/// `notices` receives what a sequential loop would push, in the same order.
///
/// Items share a container by the chunk: feeds have up to millions of trips,
/// and one container for each costs more memory than anything it holds.
pub(super) fn check_in_order<T: Sync>(
    items: &[T],
    notices: &mut NoticeContainer,
    check: impl Fn(usize, &T, &mut NoticeContainer) + Sync,
) {
    #[cfg(feature = "parallel")]
    {
        use rayon::prelude::*;
        const CHUNK: usize = 1024;
        let ctx = crate::ValidationContextState::capture();
        let results: Vec<NoticeContainer> = items
            .par_chunks(CHUNK)
            .enumerate()
            .map(|(chunk, items)| {
                let _guards = ctx.apply();
                let mut notices = NoticeContainer::new();
                for (offset, item) in items.iter().enumerate() {
                    check(chunk * CHUNK + offset, item, &mut notices);
                }
                notices
            })
            .collect();
        for result in results {
            notices.merge(result);
        }
    }

    #[cfg(not(feature = "parallel"))]
    for (index, item) in items.iter().enumerate() {
        check(index, item, notices);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NoticeSeverity, ValidationNotice};

    #[test]
    fn keeps_item_order_and_exact_totals() {
        let _limit = crate::set_notice_group_limit(Some(5));
        let items: Vec<usize> = (0..10_000).collect();
        let mut notices = NoticeContainer::new();
        check_in_order(&items, &mut notices, |index, item, notices| {
            assert_eq!(index, *item);
            if item % 700 == 1 {
                let mut notice = ValidationNotice::new("x", NoticeSeverity::Info, "x");
                notice.insert_context_field("item", *item);
                notices.push(notice);
            }
        });
        let kept: Vec<_> = notices
            .iter()
            .map(|notice| notice.context["item"].as_u64().unwrap())
            .collect();
        assert_eq!(kept, [1, 701, 1401, 2101, 2801]);
        assert_eq!(notices.total_len(), 15);
    }
}
