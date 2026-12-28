//! 授權文件：執行檔內的全文與專案檔案一致，且第三方聲明的對照完整。

use std::{collections::BTreeSet, fs, path::Path};

use folderhelm::ui::licenses::Document;

fn file(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(name);
    fs::read_to_string(path).unwrap()
}

#[test]
fn embedded_texts_are_the_project_files() {
    assert_eq!(Document::Project.text(), file("LICENSE"));
    assert_eq!(Document::ThirdParty.text(), file("THIRD-PARTY-NOTICES.md"));
    // 逐行顯示時不遺漏內容；只有換行格式可能因取出方式不同。
    for document in Document::ALL {
        let shown = document.text().lines().collect::<Vec<_>>().join("\n") + "\n";
        assert_eq!(shown, document.text().replace("\r\n", "\n"));
    }
}

#[test]
fn project_license_is_mit() {
    let license = file("LICENSE");
    let mut lines = license.lines();
    assert_eq!(lines.next(), Some("MIT License"));
    assert_eq!(lines.nth(1), Some("Copyright (c) 2026 Racious"));
    assert_eq!(env!("CARGO_PKG_LICENSE"), "MIT");
}

/// `nu-ansi-term` 註明借用 coloriz，但沒有附上原作者的聲明。
#[test]
fn coloriz_notice_is_complete() {
    let notices = file("THIRD-PARTY-NOTICES.md").replace("\r\n", "\n");
    // 兩份都是標準 MIT，只有著作權人不同。
    let project = file("LICENSE").replace("\r\n", "\n");
    let coloriz = project.replace("(c) 2026 Racious", "(c) 2021 navier");
    assert_ne!(coloriz, project);
    let start = notices.find(&coloriz).expect("缺少完整的 coloriz 聲明");
    let heading = notices[..start].rfind("### T").unwrap() + 4;
    let entry = notices
        .lines()
        .find(|line| line.starts_with("- **nu-ansi-term**｜"))
        .unwrap();
    let text = format!("全文 {}｜", &notices[heading..heading + 4]);
    assert!(entry.contains(&text), "{entry}");
    assert!(entry.contains("https://github.com/navierr/coloriz"));
}

/// 改寫自其他專案的部分，都對應到原作者的聲明。
#[test]
fn derived_code_names_its_original_authors() {
    let notices = file("THIRD-PARTY-NOTICES.md").replace("\r\n", "\n");
    let section = notices
        .split("\n## ")
        .find(|section| section.starts_with("套件中改寫自其他專案的部分"))
        .unwrap();
    let entries: Vec<_> = section.lines().filter(|l| l.starts_with("- **")).collect();
    let text = |entry: &str| {
        let number = entry.split("｜全文 ").nth(1).unwrap().get(..4).unwrap();
        let (_, rest) = notices.split_once(&format!("\n### {number}\n")).unwrap();
        rest.split("~~~~~~~~~~~~").nth(1).unwrap().to_string()
    };
    for (package, author) in [
        ("image-webp", "Copyright (c) 2010, Google Inc."),
        ("zmij", "Copyright (c) 2025 Victor Zverovich"),
        ("spin", "Copyright 2011-present Facebook, Inc."),
        ("parking_lot", "Copyright Howard Hinnant 2007-2010."),
        ("zune-inflate", "Copyright 2016 Eric Biggers"),
        ("hashbrown", "Copyright 2018 The Abseil Authors."),
        ("rustybuzz、ttf-parser", "Behdad Esfahbod"),
        ("tiny-skia", "Copyright (c) 2020 Daniel \"Lokathor\" Gee."),
        (
            "fixedbitset",
            "Copyright (c) 2016 The Odds Project Developers",
        ),
        ("data-url", "Copyright (c) 2014 Sean McArthur"),
        (
            "fontdb",
            "Copyright © 2018 The Pathfinder Project Developers.",
        ),
        ("gpui_windows", "Copyright (c) Microsoft Corporation"),
        ("rand", "contributors listed in CREDITS.TXT"),
        (
            "hdrhistogram",
            "Copyright (c) 2012, 2013, 2014, 2015, 2016 Gil Tene",
        ),
        ("png、zune-jpeg", "Copyright (c) 2017 Sean Barrett"),
        ("png", "Copyright (c) 2016 Joshua Holmer"),
        ("tiff", "Copyright (c) 2021 Simon Large, Skirrid Systems"),
        ("once_cell", "Nikita Pekin and lazycell contributors"),
        ("rayon", "Orson Peters"),
        ("crossbeam-queue", "Copyright (c) 2010-2011 Dmitry Vyukov."),
        ("color_quant", "Stuart Coyle 2004-2006"),
        ("vswhom-sys", "Jonathan Blow"),
        ("derive_more-impl", "Copyright (c) 2021 Matthijs Brobbel"),
        ("pin-project-internal", "Copyright (c) 2018 Xidorn Quan"),
        ("winnow", "Copyright (c) 2014-2019 Geoffroy Couprie"),
    ] {
        let prefix = format!("- **{package}**｜");
        let found = entries
            .iter()
            .filter(|entry| entry.starts_with(&prefix))
            .any(|entry| entry.contains(author) || text(entry).contains(author));
        assert!(found, "{package} 缺少 {author}");
    }
    // 每個項目都屬於仍在使用的套件，而且有自己的全文。
    for entry in entries {
        let names = entry[4..].split_once("**").unwrap().0;
        for name in names.split('、') {
            assert!(notices.contains(&format!("\n- **{name} ")), "{name}");
        }
        assert!(!text(entry).trim().is_empty());
    }
}

/// 對照表引用的每一份全文都存在，也沒有多餘的全文。
#[test]
fn every_referenced_text_is_included() {
    let notices = file("THIRD-PARTY-NOTICES.md");
    let number = |text: &str| {
        let digits = text.get(..4)?;
        let valid = digits.starts_with('T') && digits[1..].bytes().all(|b| b.is_ascii_digit());
        valid.then(|| digits.to_string())
    };
    let mut included = BTreeSet::new();
    let mut referenced = BTreeSet::new();
    let mut inside = false;
    for line in notices.lines() {
        if line.starts_with("~~~~~~~~~~~~") {
            inside = !inside;
        } else if inside {
            // 全文內容不解讀
        } else if let Some(heading) = line.strip_prefix("### ") {
            included.extend(number(heading));
        } else {
            referenced.extend(line.split([' ', '、', '｜']).filter_map(number));
        }
    }
    assert!(!inside, "全文區塊沒有結尾");
    assert!(!included.is_empty());
    assert_eq!(included, referenced);
}
