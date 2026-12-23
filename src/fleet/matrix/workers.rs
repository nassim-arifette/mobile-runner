//! Use at most one thread per permitted worker, even for a long queue.
//! A slow device never holds back the next free worker.
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) fn ordered<T: Send>(
    count: usize,
    width: usize,
    task: impl Fn(usize) -> T + Sync,
) -> Vec<T> {
    assert!(width > 0);
    if width == 1 || count <= 1 {
        return (0..count).map(task).collect();
    }
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let work = || {
            let mut rows = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= count {
                    return rows;
                }
                rows.push((i, task(i)));
            }
        };
        let pool: Vec<_> = (1..width.min(count)).map(|_| scope.spawn(work)).collect();
        let mut results = work();
        for worker in pool {
            results.extend(worker.join().unwrap());
        }
        results.sort_unstable_by_key(|row| row.0);
        results.into_iter().map(|(_, row)| row).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn bounded_workers_fill_vacancies_and_preserve_order() {
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let first = Barrier::new(3);
        let result = ordered(64, 3, |i| {
            let now = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            if i < 3 {
                first.wait();
            }
            active.fetch_sub(1, Ordering::SeqCst);
            i
        });
        assert_eq!(peak.load(Ordering::SeqCst), 3);
        assert_eq!(result, (0..64).collect::<Vec<_>>());
        assert_eq!(ordered(1, 8, |i| i), [0]);
    }
}
