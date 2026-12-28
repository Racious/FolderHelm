//! `--measure`：在真實視窗中量測載入、排序與捲動，印出結果後結束。

use std::time::{Duration, Instant};

use futures::channel::oneshot;
use gpui::{App, AsyncApp, Entity, Pixels, Window, WindowHandle, point, profiler, px};

use super::browser::{Browser, LoadTimings};
use crate::listing::Status;

const LOAD_SAMPLES: usize = 20;
const SCROLL_FRAMES: usize = 400;
/// 滾輪一格約三列。
const WHEEL_STEP: Pixels = px(96.);
const TIMEOUT: Duration = Duration::from_secs(30);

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
    wait_until_sorted(window, cx).await?;

    let (mut first_batch, mut first_frame) = (Vec::new(), Vec::new());
    let (mut loaded, mut sorted, mut total) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..LOAD_SAMPLES {
        let mut frames = profiler::FrameTimingCollector::new();
        window.update(cx, |browser, _, cx| browser.reload(cx))?;
        let timings = wait_until_sorted(window, cx).await?;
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
    let (count, scrollable) = window.update(cx, |browser, _, _| {
        let max = browser.scroll_handle().0.borrow().base_handle.max_offset();
        (browser.listing().row_count(), max.y > px(0.))
    })?;
    println!("項目數 {count}，重新載入 {LOAD_SAMPLES} 次，起點皆為呼叫 reload");
    report("首批套用至清單", first_batch);
    report("首批後第一幀繪製完成", first_frame);
    report("列舉完成", loaded);
    report("完整排序（送出至套用）", sorted);
    report("載入加排序合計", total);

    if !scrollable {
        println!("捲動：清單未超出畫面，沒有樣本");
        return Ok(());
    }
    measure_scroll(window, Pattern::Sweep, cx).await?;
    measure_scroll(window, Pattern::Wheel, cx).await?;
    let built = window.update(cx, |browser, _, _| browser.max_rows_built())?;
    println!("單次繪製最多建立 {built} 列");
    Ok(())
}

#[derive(Clone, Copy)]
enum Pattern {
    /// 均勻掃過整份清單，大量項目時每幀都是全新的列。
    Sweep,
    /// 每幀前進一格滾輪的距離，多數列與上一幀相同。
    Wheel,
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
    let active_before = window.update(cx, |_, window, cx| {
        let browser = cx.entity();
        window.on_next_frame(move |window, cx| scroll_step(browser, pattern, 0, done, window, cx));
        window.is_window_active()
    })?;
    finished.await?;
    let active_after = window.update(cx, |_, window, _| window.is_window_active())?;
    let frames = collect_draws(&mut frames);
    let name = match pattern {
        Pattern::Sweep => "由頂端均勻掃到底端",
        Pattern::Wheel => "每幀前進 3 列",
    };
    println!("捲動 {SCROLL_FRAMES} 步，{name}");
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

async fn wait_until_sorted(
    window: WindowHandle<Browser>,
    cx: &mut AsyncApp,
) -> anyhow::Result<LoadTimings> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let (timings, status) = window.update(cx, |browser, _, _| {
            (browser.timings(), browser.listing().status().clone())
        })?;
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
    browser: Entity<Browser>,
    pattern: Pattern,
    step: usize,
    done: oneshot::Sender<()>,
    window: &mut Window,
    cx: &mut App,
) {
    if step > SCROLL_FRAMES {
        // 接收端只在視窗關閉時消失，此時量測已無意義。
        let _ = done.send(());
        return;
    }
    browser.update(cx, |browser, cx| {
        let handle = browser.scroll_handle().0.borrow().base_handle.clone();
        let max = handle.max_offset().y;
        let distance = match pattern {
            Pattern::Sweep => max * (step as f32 / SCROLL_FRAMES as f32),
            Pattern::Wheel => (WHEEL_STEP * step as f32).min(max),
        };
        handle.set_offset(point(px(0.), -distance));
        cx.notify();
    });
    window
        .on_next_frame(move |window, cx| scroll_step(browser, pattern, step + 1, done, window, cx));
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
