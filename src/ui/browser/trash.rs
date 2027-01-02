use super::{
    Pane,
    operations::{Request, failure_name},
};
use crate::{
    cli::Location,
    file_ops::{Batch, Failure, Prepared, Recycler},
    open::visible,
};
use gpui::Context;
use std::{collections::HashSet, path::PathBuf};

impl Pane {
    pub(super) fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let Location::Folder(root) = &self.location else {
            return;
        };
        if self.selection_count() == 0 {
            return self.message("請先選取要移到資源回收筒的項目。", cx);
        }
        let paths = self.transfer_paths(root);
        if !paths.is_empty() {
            cx.emit(Request::Prepare(paths))
        }
    }
    pub(super) fn transfer_paths(&self, root: &std::path::Path) -> Vec<(PathBuf, bool)> {
        let mut paths = Vec::with_capacity(self.selection_count());
        for r in 0..self.listing.row_count() {
            if let Some(id) = self.listing.entry_index_at(r)
                && self.is_selected(id)
                && let Some(e) = self.listing.entry(id)
            {
                paths.push((root.join(e.relative_path()), e.is_folder()))
            }
        }
        if self.searching() {
            let folders: HashSet<_> = paths
                .iter()
                .filter(|(_, f)| *f)
                .map(|(p, _)| p.clone())
                .collect();
            paths.retain(|(p, _)| !p.ancestors().skip(1).any(|a| folders.contains(a)));
        }
        paths
    }
    pub(super) fn trash_changed(&mut self, b: &Batch, origin: bool, cx: &mut Context<Self>) {
        use super::{operations::relative, selection::Saved};
        let Location::Folder(root) = &self.location else {
            return;
        };
        let mut paths = Vec::new();
        for item in b.moved.iter().chain(&b.uncertain) {
            if !b.restoring && item.folder && relative(root, &item.path).is_some() {
                // 被移走的資料夾與子分頁都返回該資料夾的父層，不建立新導覽紀錄。
                self.location = Location::Folder(item.path.parent().unwrap().to_owned());
                self.filter_input.update(cx, |i, cx| i.set_text("", cx));
                self.listing.set_filter("");
                self.restore_selection = None;
                self.scroll_to_top();
                self.load(cx);
                return;
            }
            if let Some(tail) = relative(&item.path, root)
                && tail.file_name().is_some()
                && (self.searching() || tail.components().count() == 1)
            {
                paths.push(tail.to_owned());
            }
        }
        if paths.is_empty() {
            return;
        }
        if b.restoring {
            paths.retain(|p| self.listing.accepts(p.file_name().unwrap()));
            if origin && !paths.is_empty() {
                self.restore_selection = Some(Saved::many(paths));
                self.load(cx)
            } else {
                self.reload(cx)
            }
            return;
        }
        let removed: HashSet<_> = paths.into_iter().collect();
        let offset = self.scroll.0.borrow().base_handle.offset();
        let mut previous = None;
        let mut next = None;
        let mut found = false;
        for row in 0..self.listing.row_count() {
            let Some(entry) = self
                .listing
                .entry_index_at(row)
                .and_then(|i| self.listing.entry(i))
            else {
                continue;
            };
            let path = entry.relative_path();
            if removed.contains(&path)
                || self.searching() && path.ancestors().skip(1).any(|p| removed.contains(p))
            {
                found = true;
                next = None;
            } else {
                previous = Some(row);
                if found && next.is_none() {
                    next = Some(row)
                }
            }
        }
        if found && origin {
            let focus = next
                .or(previous)
                .and_then(|r| self.listing.entry_index_at(r))
                .and_then(|i| self.listing.entry(i))
                .map(|e| e.relative_path());
            self.restore_selection = Some(Saved::focus_only(focus));
            self.load(cx)
        } else {
            self.reload(cx)
        }
        self.restore_offset = Some(offset);
    }
}

pub(super) fn prepare(bin: &dyn Recycler, paths: Vec<(PathBuf, bool)>) -> Vec<Prepared> {
    paths
        .into_iter()
        .map(|(path, f)| {
            bin.inspect(&path, f).map_err(|reason| Failure {
                path,
                reason,
                discarded: false,
            })
        })
        .collect()
}
pub(super) fn details(items: &[Prepared]) -> [String; 3] {
    let mut names = Vec::new();
    let mut places = Vec::new();
    for item in items.iter().take(3) {
        let path = match item {
            Ok(i) => &i.path,
            Err(e) => &e.path,
        };
        names.push(failure_name(path));
        // 同一資料夾內選取多項時，位置只列一次。
        let place = visible(path.parent().unwrap().as_os_str());
        if !places.contains(&place) {
            places.push(place)
        }
    }
    if items.len() > 3 {
        names.push(format!("另有 {} 項", items.len() - 3))
    }
    [
        names.join("、"),
        places.join("、"),
        format!("共 {} 個項目", items.len()),
    ]
}

/// 只說批次結果能證明的事。回收不明的項目最先列出，其餘失敗才受筆數上限限制。
fn describe_move(b: &Batch) -> String {
    use crate::file_ops::Error;
    let verb = if b.redo { "重做" } else { "復原" };
    let mut text = String::new();
    if b.completed > 0 {
        text.push_str(&format!("已{verb}移動 {} 項。", b.completed))
    }
    let unverified = b.arrived.iter().filter(|i| i.unverified()).count();
    if unverified > 0 {
        text.push_str(&format!(
            "其中 {unverified} 項已移動，但無法確認，未加入復原。"
        ))
    }
    // 回收不明會停止該批，因此最多一項。
    let unknown = b
        .failures
        .iter()
        .find(|f| f.reason == Error::UnverifiedMove);
    let others: Vec<_> = b
        .failures
        .iter()
        .filter(|f| f.reason != Error::UnverifiedMove)
        .collect();
    // 每個完成的項目最多還原或移回一項。多出來的，就是先還原、後續卻沒有完成。
    let restored = b.arrived.len() > b.completed;
    if let Some(f) = unknown {
        // 只有這一項失敗時，才能確定先還原的就是它。
        text.push_str(&format!(
            "『{}』{}無法確認{}是否已移到資源回收筒。",
            failure_name(&f.path),
            match (restored && others.is_empty(), b.redo) {
                (false, _) => "",
                (true, false) => "的原檔已還原，但",
                (true, true) => "的複本已還原到目的位置，但",
            },
            match (restored && others.is_empty(), b.redo) {
                (false, _) => "",
                (true, false) => "複本",
                (true, true) => "原檔",
            }
        ))
    }
    // 這些原因代表某一端不是原項目，或無從確認。
    let doubtful = others.iter().any(|f| {
        matches!(
            f.reason,
            Error::Changed | Error::Unconfirmed | Error::Missing
        )
    });
    let partly = !others.is_empty() && (b.retained || restored);
    if partly {
        text.push_str(match (others.len(), b.completed, unknown) {
            (1, 0, None) => "",
            (1, _, None) => "另有 1 項的",
            _ => "至少 1 項的",
        });
        text.push_str(if b.redo {
            "複本已還原到目的位置"
        } else {
            "原檔已還原"
        });
        // retained 只表示原路徑仍有東西，且沒有移入資源回收筒，不能證明它是原複本。
        text.push_str(match (b.redo, others.len()) {
            // 多出的還原項目可能是回收不明的那一項，不能再往下推論。
            _ if unknown.is_some() && !b.retained => "。",
            (_, 1) if doubtful => "，但無法確認來源與目的位置目前的項目。",
            (true, _) => "，原檔未移到資源回收筒。",
            (false, 1) if b.retained => "，複本未能移到資源回收筒，目的位置仍有同名項目。",
            (false, _) => "，但未能回收複本。",
        })
    }
    if !others.is_empty() {
        text.push_str(&format!(
            "{}{} 項未完成{verb}。",
            if unknown.is_some() { "另有 " } else { "" },
            others.len()
        ));
        for f in others.iter().take(3) {
            text.push_str(&format!("『{}』，{}。", failure_name(&f.path), f.reason))
        }
        if others.len() > 3 {
            text.push_str(&format!("另有 {} 項未列出。", others.len() - 3))
        }
    }
    let lost = b.failures.iter().filter(|f| f.discarded).count();
    if lost > 0 {
        text.push_str(&format!("{lost} 項已失效，不能再復原或重做。"))
    }
    if b.skipped > 0 {
        text.push_str(&format!("其餘 {} 項未處理。", b.skipped))
    }
    if unknown.is_some() || doubtful || !others.is_empty() && !partly {
        text.push_str("請檢查來源與目的位置。")
    }
    text
}

pub(super) fn describe(b: &Batch, undo: bool) -> String {
    if b.moving {
        return describe_move(b);
    }
    let mut msg = Vec::new();
    if !b.moved.is_empty() {
        let what = if b.moved.len() == 1 && b.failures.is_empty() {
            format!("『{}』", failure_name(&b.moved[0].path))
        } else {
            format!(" {} 個項目", b.moved.len())
        };
        msg.push(if b.restoring {
            format!("已還原{what}。")
        } else if undo {
            format!("已將{what}移到資源回收筒，按 Ctrl+Y 可重做。")
        } else {
            format!(
                "{}將{what}移到資源回收筒，按 Ctrl+Z 可復原。",
                if b.redo { "已重做，" } else { "已" }
            )
        });
    }
    if let Some(f) = b.failures.first() {
        let verb = if b.restoring { "還原" } else { "移動" };
        msg.push(format!(
            "{} 個未{verb}。『{}』，{}。",
            b.failures.len(),
            failure_name(&f.path),
            if b.restoring && matches!(f.reason, crate::file_ops::Error::Exists) {
                "原位置已有同名項目，請先移走或改名後再試".to_owned()
            } else {
                f.reason.to_string()
            }
        ));
        let lost = b.failures.iter().filter(|e| e.discarded).count();
        if undo && !b.restoring {
            if b.failures.len() > 1 {
                msg.push(format!("另有 {} 項未移動。", b.failures.len() - 1));
            }
        }
        if lost > 0 {
            // 紀錄失效只表示不能再操作，不能證明複本現在的位置。
            msg.push(format!(
                "已移除 {lost} 項失效紀錄{}。",
                if undo && !b.restoring {
                    "，無法再透過操作紀錄回收或復原，請檢查複本位置"
                } else {
                    ""
                }
            ))
        }
    }
    if let Some(i) = &b.uncertain {
        // 只在移入時發生。復原方向移入的是複本，不是被複製的來源。
        msg.push(format!(
            "無法確認『{}』是否已移到資源回收筒，該項無法透過操作紀錄復原或重做。請檢查{}與資源回收筒。",
            failure_name(&i.path),
            if undo { "複本位置" } else { "原位置" }
        ));
        if b.skipped > 0 {
            msg.push(format!("其餘 {} 項未處理。", b.skipped))
        }
    }
    msg.join("")
}

#[test]
fn trash_ui_details() {
    let v: Vec<Prepared> = ["a", "b", "c", "d", "e"]
        .map(|s| {
            Err(Failure {
                path: PathBuf::from("folder").join(s),
                reason: crate::file_ops::Error::Missing,
                discarded: false,
            })
        })
        .into();
    assert_eq!(details(&v), ["a、b、c、另有 2 項", "folder", "共 5 個項目"]);
    let mut mixed = v;
    mixed[1] = Err(Failure {
        path: PathBuf::from("other").join("b"),
        reason: crate::file_ops::Error::Missing,
        discarded: false,
    });
    assert_eq!(details(&mixed)[1], "folder、other");
}

#[test]
fn copy_failure_summary() {
    let batch = Batch {
        failures: (0..300)
            .map(|i| Failure {
                path: PathBuf::from(format!("copy-{i}")),
                reason: crate::file_ops::Error::Invalid(if i == 0 {
                    "容量不足"
                } else {
                    "次要原因"
                }),
                discarded: true,
            })
            .collect(),
        ..Default::default()
    };
    let text = describe(&batch, true);
    assert!(text.contains("『copy-0』，容量不足") && text.contains("另有 299 項"));
    assert_eq!(text.matches("copy-").count(), 1);
    assert!(!text.contains("次要原因"));
    assert!(text.contains("已移除 300 項") && text.contains("請檢查複本位置"));
    assert!(text.contains("無法再透過操作紀錄回收或復原") && !text.contains("留在原處"));
}

/// 移入前失敗、核對不明與未處理並存時，各項各說一次，不互相套用。
#[test]
fn unverified_notice_with_failures() {
    use crate::file_ops::{Error, Item, Key};
    let item = |path: &str| Item {
        path: path.into(),
        folder: false,
        key: Key(1, 1, 1),
        proof: None,
    };
    let b = Batch {
        moved: vec![item("a")],
        failures: vec![Failure {
            path: "x".into(),
            reason: Error::Busy,
            discarded: false,
        }],
        uncertain: Some(item("b")),
        skipped: 2,
        ..Default::default()
    };
    for (undo, key, place) in [
        (false, "按 Ctrl+Z 可復原", "原位置"),
        (true, "按 Ctrl+Y 可重做", "複本位置"),
    ] {
        assert_eq!(
            describe(&b, undo),
            format!(
                "已將 1 個項目移到資源回收筒，{key}。1 個未移動。『x』，{}。\
                 無法確認『b』是否已移到資源回收筒，該項無法透過操作紀錄復原或重做。\
                 請檢查{place}與資源回收筒。其餘 2 項未處理。",
                Error::Busy
            )
        )
    }
}

#[test]
fn move_notice_counts() {
    let mut b = Batch {
        moving: true,
        completed: 3,
        ..Default::default()
    };
    assert_eq!(describe(&b, true), "已復原移動 3 項。");
    b.redo = true;
    assert_eq!(describe(&b, false), "已重做移動 3 項。");
    b.redo = false;
    b.retained = true;
    b.failures.push(crate::file_ops::Failure {
        path: "copy".into(),
        reason: crate::file_ops::Error::Busy,
        discarded: false,
    });
    let msg = describe(&b, true);
    for s in [
        "已復原移動 3 項",
        "原檔已還原，複本未能移到資源回收筒",
        "1 項未完成",
        "copy",
        "使用中",
    ] {
        assert!(msg.contains(s), "{msg}")
    }
}

#[test]
fn move_notice_claims_only_what_is_known() {
    use crate::file_ops::{Error, Item, Key};
    let item = |path: &str| Item {
        path: path.into(),
        folder: false,
        key: Key(1, 1, 1),
        proof: None,
    };
    let failure = |path: &str, reason, discarded| Failure {
        path: path.into(),
        reason,
        discarded,
    };
    // 多項失敗時，各自的原因不互相套用，也不指定哪一項已還原。
    let mut b = Batch {
        moving: true,
        retained: true,
        completed: 2,
        failures: vec![
            failure("from/a", Error::MissingParent, false),
            failure("to/b", Error::Busy, false),
        ],
        ..Default::default()
    };
    assert_eq!(
        describe(&b, true),
        "已復原移動 2 項。至少 1 項的原檔已還原，但未能回收複本。2 項未完成復原。\
         『a』，原位置的上層資料夾已不存在。『b』，項目使用中，請關閉使用它的程式後再試。"
    );
    // 回收紀錄不明的項目停止該批，不說已回收。
    b = Batch {
        moving: true,
        arrived: vec![item("from/a")],
        failures: vec![failure("to/a", Error::UnverifiedMove, true)],
        uncertain: Some(item("to/a")),
        skipped: 2,
        ..Default::default()
    };
    let rest = "1 項已失效，不能再復原或重做。其餘 2 項未處理。請檢查來源與目的位置。";
    assert_eq!(
        describe(&b, true),
        format!("『a』的原檔已還原，但無法確認複本是否已移到資源回收筒。{rest}")
    );
    b.redo = true;
    assert_eq!(
        describe(&b, false),
        format!("『a』的複本已還原到目的位置，但無法確認原檔是否已移到資源回收筒。{rest}")
    );
    // 沒有還原的證據，只列原因。
    b = Batch {
        moving: true,
        redo: true,
        failures: (0..5)
            .map(|i| failure(&format!("x{i}"), Error::Changed, true))
            .collect(),
        ..Default::default()
    };
    let text = describe(&b, false);
    assert!(
        text.starts_with("5 項未完成重做。『x0』，原項目已被替換。"),
        "{text}"
    );
    assert!(text.ends_with("『x2』，原項目已被替換。另有 2 項未列出。5 項已失效，不能再復原或重做。請檢查來源與目的位置。"), "{text}");
    assert!(!text.contains("已重做") && !text.contains("已還原"));
}

/// 一般失敗超過三筆時，回收不明的項目仍排在前面，各種數量不重複計算。
#[test]
fn unconfirmed_item_survives_the_limit() {
    use crate::file_ops::{Error, Item, Key};
    let failure = |path: String, reason, discarded| Failure {
        path: path.into(),
        reason,
        discarded,
    };
    for (redo, verb) in [(false, "復原"), (true, "重做")] {
        for (count, unknown) in [(2, true), (3, true), (4, true), (4, false)] {
            let mut b = Batch {
                moving: true,
                redo,
                completed: 2,
                failures: (0..count)
                    .map(|i| failure(format!("f{i}"), Error::Busy, false))
                    .collect(),
                ..Default::default()
            };
            if unknown {
                b.failures
                    .push(failure("X".into(), Error::UnverifiedMove, true));
                b.skipped = 5;
                b.uncertain = Some(Item {
                    path: "X".into(),
                    folder: false,
                    key: Key(1, 1, 1),
                    proof: None,
                })
            }
            let text = describe(&b, !redo);
            println!("{text}");
            let lead = if unknown {
                "『X』無法確認是否已移到資源回收筒。另有 "
            } else {
                ""
            };
            assert!(
                text.starts_with(&format!(
                    "已{verb}移動 2 項。{lead}{count} 項未完成{verb}。『f0』"
                )),
                "{text}"
            );
            let has = |s: &str, n: usize| assert_eq!(text.matches(s).count(), n, "{s}: {text}");
            has("『X』", usize::from(unknown));
            has("無法確認", usize::from(unknown));
            has("使用中", count.min(3));
            has("另有 1 項未列出。", usize::from(count == 4));
            has("未列出", usize::from(count == 4));
            has("1 項已失效", usize::from(unknown));
            has("其餘 5 項未處理。", usize::from(unknown));
            has("已還原", 0);
        }
    }
}
