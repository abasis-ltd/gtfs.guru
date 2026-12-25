//! Running a check over many items in parallel with notices in item order.

use crate::NoticeContainer;

/// Calls `check` on every item, spread over the rayon pool when there is one.
/// `notices` receives what a sequential loop would push, in the same order.
///
/// Neighbouring items share a container: feeds have up to millions of trips,
/// and one container for each costs more memory than anything it holds. The
/// notice cap applies to every container, so a check that finds something in
/// every item keeps few notices, and builds few with
/// [`NoticeContainer::push_with`].
pub(super) fn check_in_order<T: Sync>(
    items: &[T],
    notices: &mut NoticeContainer,
    check: impl Fn(usize, &T, &mut NoticeContainer) + Sync,
) {
    check_in_chunks(items, 1024, notices, check);
}

/// Use smaller chunks when a single item can represent an entire shape.
pub(super) fn check_in_chunks<T: Sync>(
    items: &[T],
    chunk_size: usize,
    notices: &mut NoticeContainer,
    check: impl Fn(usize, &T, &mut NoticeContainer) + Sync,
) {
    debug_assert!(chunk_size > 0);
    #[cfg(feature = "parallel")]
    {
        use rayon::prelude::*;
        let ctx = crate::ValidationContextState::capture();
        let results: Vec<NoticeContainer> = items
            .par_chunks(chunk_size)
            .enumerate()
            .fold(
                || NoticeContainer::with_group_limit(ctx.notice_group_limit),
                |mut notices, (chunk, items)| {
                    let _guards = ctx.apply();
                    for (offset, item) in items.iter().enumerate() {
                        check(chunk * chunk_size + offset, item, &mut notices);
                    }
                    notices
                },
            )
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

    #[test]
    fn builds_few_of_the_notices_the_cap_drops() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let items = vec![(); 200_000];
        let built = AtomicUsize::new(0);
        let run = || {
            let _limit = crate::set_notice_group_limit(Some(5));
            let mut notices = NoticeContainer::new();
            check_in_order(&items, &mut notices, |_, _, notices| {
                notices.push_with("x", NoticeSeverity::Info, || {
                    built.fetch_add(1, Ordering::Relaxed);
                    ValidationNotice::new("x", NoticeSeverity::Info, "x")
                });
            });
            (notices.len(), notices.total_len())
        };
        // One thread, as the others would steal and split at random.
        #[cfg(feature = "parallel")]
        let counts = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap()
            .install(run);
        #[cfg(not(feature = "parallel"))]
        let counts = run();
        assert_eq!(counts, (5, 200_000));
        assert!(built.into_inner() <= 20);
    }
}
