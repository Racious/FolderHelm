//! `--measure`：在真實視窗中量測載入、排序與捲動，印出結果後結束。

use std::time::{Duration, Instant};

use futures::channel::oneshot;
use gpui::{App, AsyncApp, Entity, Pixels, Window, WindowHandle, point, profiler, px};

use super::browser::{Browser, LoadTimings, Pane, Thumbnails, ViewMode};
use crate::{cli::Location, listing::Status, thumbnail::supports};

const LOAD_SAMPLES: usize = 20;
const SCROLL_FRAMES: usize = 400;
/// 滾輪一格約三列。
const WHEEL_STEP: Pixels = px(108.);
const TIMEOUT: Duration = Duration::from_secs(30);
const THUMBNAIL_ROUNDS: usize = 3;
/// 由頂端捲到底端的步數。
const THUMBNAIL_STEPS: usize = 120;

pub fn start(window: WindowHandle<Browser>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let code = match run(window, cx).await {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("量測失敗：{error:#}");
                1
            }
        };
        std::process::exit(code);
    })
    .detach();
}

async fn run(window: WindowHandle<Browser>, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let _ = profiler::set_trace_enabled(true);
    let mode = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    println!("編譯模式 {mode}");
    let pane = window.update(cx, |browser, _, _| browser.pane().clone())?;
    wait_until_sorted(&pane, cx).await?;

    let (mut first_batch, mut first_frame) = (Vec::new(), Vec::new());
    let (mut loaded, mut sorted, mut total) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..LOAD_SAMPLES {
        let mut frames = profiler::FrameTimingCollector::new();
        pane.update(cx, Pane::reload);
        let timings = wait_until_sorted(&pane, cx).await?;
        // 等最後一次更新畫出來，再收集這一輪的幀。
        cx.background_executor()
            .timer(Duration::from_millis(60))
            .await;

        // 空資料夾沒有批次，以載入完成代替。
        let first = timings.first_batch.or(timings.loaded);
        if let Some(first) = first {
            first_batch.push(first - timings.started);
            let drawn = collect_draws(&mut frames)
                .into_iter()
                .find(|frame| frame.draw_start >= first);
            first_frame.extend(drawn.map(|frame| frame.draw_end - timings.started));
        }
        loaded.extend(timings.loaded.map(|at| at - timings.started));
        if let (Some(requested), Some(done)) = (timings.sort_requested, timings.sorted) {
            sorted.push(done - requested);
            total.push(done - timings.started);
        }
    }
    let (count, scrollable) = pane.read_with(cx, |pane, _| {
        let max = pane.scroll_handle().0.borrow().base_handle.max_offset();
        (pane.listing().row_count(), max.y > px(0.))
    });
    println!("項目數 {count}，重新載入 {LOAD_SAMPLES} 次，起點皆為呼叫 reload");
    report("首批套用至清單", first_batch);
    report("首批後第一幀繪製完成", first_frame);
    report("列舉完成", loaded);
    report("完整排序（送出至套用）", sorted);
    report("載入加排序合計", total);

    if scrollable {
        measure_scroll(window, Pattern::Sweep, cx).await?;
        measure_scroll(window, Pattern::Wheel, cx).await?;
        let built = pane.read_with(cx, |pane, _| pane.max_rows_built());
        println!("單次繪製最多建立 {built} 列");
    } else {
        println!("捲動：清單未超出畫面，沒有樣本");
    }
    measure_thumbnails(window, &pane, cx).await
}

/// 大圖示檢視下，縮圖開啟與關閉的對照。
///
/// 冷：重新整理使先前的縮圖全部失效，須重讀內容；系統的檔案快取不清除。
/// 熱：緊接著再捲一次，仍在快取中的不必重讀。
async fn measure_thumbnails(
    window: WindowHandle<Browser>,
    pane: &Entity<Pane>,
    cx: &mut AsyncApp,
) -> anyhow::Result<()> {
    let pictures = pane.read_with(cx, |pane, _| {
        let listing = pane.listing();
        let entries = (0..listing.row_count()).filter_map(|row| listing.entry_at(row));
        match pane.location() {
            Location::Folder(_) => entries.filter(|entry| supports(entry)).count(),
            Location::Demo => 0,
        }
    });
    if pictures == 0 {
        return Ok(());
    }
    println!(
        "縮圖：大圖示，{pictures} 張圖片，{THUMBNAIL_ROUNDS} 輪，每次捲動 {THUMBNAIL_STEPS} 步"
    );
    pane.update(cx, |pane, cx| pane.set_mode(ViewMode::LargeIcons, cx));
    for round in 1..=THUMBNAIL_ROUNDS {
        for enabled in [false, true] {
            pane.update(cx, |pane, cx| {
                pane.set_thumbnails(enabled, cx);
                pane.scroll_handle()
                    .0
                    .borrow()
                    .base_handle
                    .set_offset(point(px(0.), px(0.)));
                pane.reload(cx);
            });
            let name = if enabled { "開" } else { "關" };
            println!("第 {round} 輪，縮圖{name}");
            let started = Instant::now();
            let failed = cx.update(|cx| cx.global::<Thumbnails>().stats().failed);
            let mut frames = profiler::FrameTimingCollector::new();
            let (mut listed, mut first, mut filled) = (None, None, None);
            // 沒有工作也沒有縮圖的時間、當時的累計次數，以及之後要求重新繪製的時刻。
            let mut quiet = None;
            while filled.is_none() {
                anyhow::ensure!(started.elapsed() < TIMEOUT, "等候縮圖逾時");
                cx.background_executor()
                    .timer(Duration::from_millis(1))
                    .await;
                let draws = collect_draws(&mut frames);
                let sorted = pane.read_with(cx, |pane, _| pane.timings().sorted.is_some());
                let (drawn, idle) = thumbnail_state(window, cx)?;
                let progress = cx.update(|cx| {
                    let stats = cx.global::<Thumbnails>().stats();
                    let done = stats.decoded + stats.reused + stats.failed + stats.discarded;
                    (stats.hits, stats.misses, done)
                });
                let now = started.elapsed();
                if sorted {
                    listed.get_or_insert(now);
                }
                // 關閉時畫面上可能還留著上一輪的縮圖。
                if enabled && drawn > 0 {
                    first.get_or_insert(now);
                }
                if !sorted || !idle {
                    quiet = None;
                } else if drawn > 0 || !enabled {
                    filled = Some(now);
                } else if let Some((since, seen, asked)) = quiet
                    && seen == progress
                {
                    // 縮圖的需求在繪製時提出，讀完也要重新繪製才會出現，而且整個過程可能
                    // 短於一次輪詢。再畫完整的一幀，仍沒有工作、沒有縮圖，累計次數也沒有
                    // 變動，才是第一個畫面沒有可用的縮圖。
                    if draws.iter().any(|frame| frame.draw_start >= asked) {
                        filled = Some(since);
                    }
                } else {
                    quiet = Some((now, progress, Instant::now()));
                    pane.update(cx, |_, cx| cx.notify());
                }
            }
            let ms = |time: Option<Duration>| {
                time.map_or("無".into(), |time| {
                    format!("{:.1}", time.as_secs_f64() * 1000.)
                })
            };
            println!(
                "列表可操作 {} ms，首張縮圖 {} ms，畫面補齊 {} ms",
                ms(listed),
                ms(first),
                ms(filled)
            );
            if enabled && first.is_none() {
                let after = cx.update(|cx| cx.global::<Thumbnails>().stats().failed);
                println!(
                    "第一個畫面沒有可用的縮圖，讀取失敗 {} 張；以下仍照常捲動",
                    after - failed
                );
            }
            for pass in ["冷", "熱"] {
                let before = cx.update(|cx| cx.global::<Thumbnails>().stats());
                measure_scroll(window, Pattern::Thumbnails, cx).await?;
                let settled = Instant::now();
                while !thumbnail_state(window, cx)?.1 {
                    anyhow::ensure!(settled.elapsed() < TIMEOUT, "等候縮圖逾時");
                    cx.background_executor()
                        .timer(Duration::from_millis(1))
                        .await;
                }
                let settled = settled.elapsed();
                let textures = window.update(cx, |browser, _, _| browser.texture_use())?;
                cx.update(|cx| {
                    let shared = cx.global::<Thumbnails>();
                    let (after, usage) = (shared.stats(), shared.usage());
                    println!(
                        "{pass}：停下後補齊 {} ms，解碼 {}、命中 {}、未命中 {}、淘汰 {}、丟棄 {}、失敗 {}",
                        ms(Some(settled)),
                        after.decoded - before.decoded,
                        after.hits - before.hits,
                        after.misses - before.misses,
                        after.evicted - before.evicted,
                        after.discarded - before.discarded,
                        after.failed - before.failed,
                    );
                    println!(
                        "{pass}：到目前為止同時執行最多 {}、等候最多 {}；快取 {} 筆 {} 位元組，最高 {}；輸入最高 {}；解碼暫存估計最高 {}",
                        after.running_peak,
                        after.waiting_peak,
                        after.cached,
                        after.cached_bytes,
                        after.cached_bytes_peak,
                        usage.input.peak(),
                        usage.decoding.peak(),
                    );
                    println!(
                        "{pass}：畫面貼圖 {} 張 {} 位元組，最高 {}；累計釋放 {} 張",
                        textures.count, textures.bytes, textures.peak_bytes, textures.released
                    );
                });
            }
        }
    }
    Ok(())
}

/// 畫面上的縮圖數，以及是否已沒有任何工作。
fn thumbnail_state(
    window: WindowHandle<Browser>,
    cx: &mut AsyncApp,
) -> anyhow::Result<(usize, bool)> {
    window.update(cx, |browser, _, cx| {
        let stats = cx.global::<Thumbnails>().stats();
        let idle = stats.running == 0 && stats.waiting == 0;
        (browser.drawn_thumbnails().len(), idle)
    })
}

#[derive(Clone, Copy)]
enum Pattern {
    /// 均勻掃過整份清單，大量項目時每幀都是全新的列。
    Sweep,
    /// 每幀前進一格滾輪的距離，多數列與上一幀相同。
    Wheel,
    /// 以較少的步數捲完，每步都有新的一列，用於比較縮圖。
    Thumbnails,
}

impl Pattern {
    fn steps(self) -> usize {
        match self {
            Self::Sweep | Self::Wheel => SCROLL_FRAMES,
            Self::Thumbnails => THUMBNAIL_STEPS,
        }
    }
}

/// 只取繪製的紀錄，略過呈現的紀錄。
fn collect_draws(frames: &mut profiler::FrameTimingCollector) -> Vec<profiler::FrameTiming> {
    let events = frames.collect_unseen().into_iter();
    events
        .filter_map(|event| match event {
            profiler::FrameEvent::Draw(timing) => Some(timing),
            _ => None,
        })
        .collect()
}

async fn measure_scroll(
    window: WindowHandle<Browser>,
    pattern: Pattern,
    cx: &mut AsyncApp,
) -> anyhow::Result<()> {
    let mut frames = profiler::FrameTimingCollector::new();
    let (done, finished) = oneshot::channel();
    let active_before = window.update(cx, |browser, window, _| {
        let pane = browser.pane().clone();
        window.on_next_frame(move |window, cx| scroll_step(pane, pattern, 0, done, window, cx));
        window.is_window_active()
    })?;
    finished.await?;
    let active_after = window.update(cx, |_, window, _| window.is_window_active())?;
    let frames = collect_draws(&mut frames);
    let name = match pattern {
        Pattern::Sweep => "由頂端均勻掃到底端",
        Pattern::Wheel => "每幀前進 3 列",
        Pattern::Thumbnails => "由頂端均勻捲到底端",
    };
    println!("捲動 {} 步，{name}", pattern.steps());
    let draws = frames.iter().map(|frame| frame.draw_duration()).collect();
    report("UI 幀 Window::draw（不含 GPU 呈現）", draws);
    if active_before && active_after {
        let intervals = frames
            .windows(2)
            .map(|pair| pair[1].draw_start - pair[0].draw_start)
            .collect();
        report("相鄰兩幀開始繪製的間隔", intervals);
    } else {
        println!("幀間隔：未量測，視窗不在前景時 GPUI 會限速為每秒 30 幀");
    }
    Ok(())
}

async fn wait_until_sorted(pane: &Entity<Pane>, cx: &mut AsyncApp) -> anyhow::Result<LoadTimings> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let (timings, status) = pane.read_with(cx, |pane, _| {
            (pane.timings(), pane.listing().status().clone())
        });
        if let Status::Failed(error) = status {
            anyhow::bail!("{error}");
        }
        if timings.sorted.is_some() {
            return Ok(timings);
        }
        anyhow::ensure!(Instant::now() < deadline, "等候載入逾時");
        cx.background_executor()
            .timer(Duration::from_millis(5))
            .await;
    }
}

fn scroll_step(
    pane: Entity<Pane>,
    pattern: Pattern,
    step: usize,
    done: oneshot::Sender<()>,
    window: &mut Window,
    cx: &mut App,
) {
    if step > pattern.steps() {
        // 接收端只在視窗關閉時消失，此時量測已無意義。
        let _ = done.send(());
        return;
    }
    pane.update(cx, |pane, cx| {
        let handle = pane.scroll_handle().0.borrow().base_handle.clone();
        let max = handle.max_offset().y;
        let distance = match pattern {
            Pattern::Sweep | Pattern::Thumbnails => max * (step as f32 / pattern.steps() as f32),
            Pattern::Wheel => (WHEEL_STEP * step as f32).min(max),
        };
        handle.set_offset(point(px(0.), -distance));
        cx.notify();
    });
    window.on_next_frame(move |window, cx| scroll_step(pane, pattern, step + 1, done, window, cx));
}

fn report(label: &str, mut samples: Vec<Duration>) {
    if samples.is_empty() {
        println!("{label}：沒有樣本");
        return;
    }
    samples.sort_unstable();
    let at = |percent: usize| {
        let rank = (samples.len() * percent).div_ceil(100).max(1);
        samples[rank - 1].as_secs_f64() * 1000.
    };
    println!(
        "{label}：n={} p50={:.2} p95={:.2} max={:.2} ms",
        samples.len(),
        at(50),
        at(95),
        at(100)
    );
}
