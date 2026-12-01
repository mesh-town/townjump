#![deny(clippy::all)]

//! Two streams of one node share a receive budget: with the readers standing, the unread bytes stay near the budget;
//! when the readers read, everything arrives and the budget is free again.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{create_connected_pair, create_runtime, random_payload, with_timeout};
use libudx::RecvBudget;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const BUDGET: u64 = 512 * 1024;
const FLOOR: u64 = 65_536;
const TOTAL: usize = 4 * 1024 * 1024;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_streams_hold_the_budget_and_deliver_everything() {
    with_timeout(Duration::from_secs(120), async {
        // given: two connected pairs, the receiving ends share one budget, the readers do not read
        let runtime = create_runtime();
        let budget = Arc::new(RecvBudget::new(BUDGET));
        let data = Arc::new(random_payload(TOTAL));
        let mut writers = Vec::new();
        let mut readers = Vec::new();
        let mut keep = Vec::new();
        for _ in 0..2 {
            let (a, b, sa, sb) = create_connected_pair(&runtime).await;
            keep.push((sa, sb));
            let (mut writer, reader) = (a.into_async_stream(), b.into_async_stream());
            reader.set_recv_budget(budget.clone());
            let data = data.clone();
            writers.push(tokio::spawn(async move {
                writer.write_all(&data).await.expect("write");
                writer.flush().await.expect("flush");
                writer
            }));
            readers.push(reader);
        }
        // when: the writers send for a while
        let mut peak = 0;
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            peak = peak.max(budget.used());
        }
        // then: the unread bytes stay near the budget and the writers are not done yet
        let bound = BUDGET * 5 / 4 + 2 * FLOOR;
        assert!(peak <= bound, "used peaked at {peak}, bound {bound}");
        assert!(peak > 0, "the readers hold data");
        assert!(writers.iter().all(|w| !w.is_finished()), "the writers wait");
        // when: the readers read everything
        let mut tasks = Vec::new();
        for mut reader in readers {
            tasks.push(tokio::spawn(async move {
                let mut got = vec![0u8; TOTAL];
                reader.read_exact(&mut got).await.expect("read");
                (reader, got)
            }));
        }
        let mut kept = Vec::new();
        for task in tasks {
            let (reader, got) = task.await.expect("reader");
            common::verify_payload(&data, &got);
            kept.push(reader);
        }
        // then: all arrived and the budget is free
        assert_eq!(budget.used(), 0);
        for w in writers {
            drop(w.await.expect("writer"));
        }
        drop(kept);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropped_reader_returns_budget() {
    with_timeout(Duration::from_secs(60), async {
        // given: a reader that does not read holds bytes of the budget while the sender writes
        let runtime = create_runtime();
        let budget = Arc::new(RecvBudget::new(BUDGET));
        let (a, b, _sa, _sb) = create_connected_pair(&runtime).await;
        let (mut writer, reader) = (a.into_async_stream(), b.into_async_stream());
        reader.set_recv_budget(budget.clone());
        let sender = tokio::spawn(async move {
            let _ = writer.write_all(&random_payload(1 << 20)).await;
            writer
        });
        for _ in 0..50 {
            if budget.used() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(budget.used() > 0, "the reader holds data");
        // when: the reader goes away
        drop(reader);
        // then: the budget comes back
        for _ in 0..50 {
            if budget.used() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(budget.used(), 0);
        sender.abort();
    })
    .await;
}
