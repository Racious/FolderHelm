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

pub(super) fn describe(b: &Batch, undo: bool) -> String {
    if b.moving {
        let verb = if b.redo { "重做" } else { "復原" };
        let mut text = format!("已{verb}移動 {} 項。", b.completed);
        let unverified = b.arrived.iter().filter(|i| i.unverified()).count();
        if unverified > 0 {
            text.push_str(&format!("{unverified} 項已移動，但無法確認，未加入復原。"))
        }
        if b.retained {
            text.push_str("原檔已還原，複本仍留在目的位置。")
        }
        if let Some(f) = b.failures.first() {
            text.push_str(&format!(
                "{} 項未完成。『{}』，{}。",
                b.failures.len() + b.skipped,
                failure_name(&f.path),
                f.reason
            ));
            if b.failures.iter().any(|f| f.discarded) {
                text.push_str("失效項目不能再復原或重做。")
            }
            if !b.retained && b.uncertain.is_none() {
                text.push_str("未回收的項目留在原處，已還原的項目也會保留。")
            }
        }
        if b.uncertain.is_some() {
            text.push_str(&format!("無法確認回收紀錄，剩餘 {} 項未處理。", b.skipped))
        }
        return text;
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
            if b.failures.iter().any(|e| {
                e.discarded
                    && !matches!(
                        e.reason,
                        crate::file_ops::Error::Missing | crate::file_ops::Error::Changed
                    )
            }) {
                msg.push("無法復原，無法回收的複本仍留在原處。".into());
            }
        }
        if lost > 0 {
            msg.push(format!("已移除 {lost} 項失效紀錄。"))
        }
    }
    if let Some(i) = &b.uncertain {
        msg.push(format!(
            "『{}』已移到資源回收筒，但無法透過操作紀錄還原。剩餘 {} 項未處理。",
            failure_name(&i.path),
            b.skipped
        ))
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
    assert!(text.contains("仍留在原處") && text.contains("已移除 300 項"));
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
        "原檔已還原，複本仍留在目的位置",
        "1 項未完成",
        "copy",
        "使用中",
    ] {
        assert!(msg.contains(s), "{msg}")
    }
}
