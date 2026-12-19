use serde_json::{Value, json};

const REPOSITORY_URL: &str = env!("CARGO_PKG_REPOSITORY");
const LEGACY_REPOSITORY_URL: &str = "https://github.com/forestail/Kikyo";
const MIT_LICENSE_TEXT: &str = include_str!("../../../LICENSE");

struct LibraryInfo {
    name: &'static str,
    version: &'static str,
    license: &'static str,
    scope: &'static str,
    purpose: &'static str,
    copyright: &'static str,
    url: &'static str,
}

struct LicenseNotice {
    title: &'static str,
    license: &'static str,
    scope: &'static str,
    crates: &'static str,
    url: &'static str,
    text: &'static str,
}

const LIBRARIES: &[LibraryInfo] = &[
    LibraryInfo {
        name: "encoding_rs",
        version: "0.8.44",
        license: "(Apache-2.0 OR MIT) AND BSD-3-Clause",
        scope: "共通 (kikyo-core)",
        purpose: "配列定義ファイル（UTF-8 / UTF-16 / Shift_JIS）の文字コード変換",
        copyright: "Mozilla Foundation / WHATWG",
        url: "https://github.com/hsivonen/encoding_rs",
    },
    LibraryInfo {
        name: "tao",
        version: "0.34.8",
        license: "Apache-2.0",
        scope: "共通 (UI)",
        purpose: "設定画面のネイティブウィンドウおよびイベントループ管理",
        copyright: "The Tauri Programme in the Commons Conservancy / The winit contributors",
        url: "https://github.com/tauri-apps/tao",
    },
    LibraryInfo {
        name: "wry",
        version: "0.53.5",
        license: "Apache-2.0 OR MIT",
        scope: "共通 (UI)",
        purpose: "OS 標準 WebView（WebView2 / WKWebView）の制御",
        copyright: "Ngo Iok Ui & Tauri Programme within The Commons Conservancy",
        url: "https://github.com/tauri-apps/wry",
    },
    LibraryInfo {
        name: "serde",
        version: "1.0.230",
        license: "MIT OR Apache-2.0",
        scope: "共通",
        purpose: "統計データ・除外条件・UI 通信データのシリアライズ",
        copyright: "Erick Tryzelaar & David Tolnay",
        url: "https://github.com/serde-rs/serde",
    },
    LibraryInfo {
        name: "serde_json",
        version: "1.0.157",
        license: "MIT OR Apache-2.0",
        scope: "共通",
        purpose: "JSON データの読み込み・書き出し・IPC 通信",
        copyright: "Serde contributors",
        url: "https://github.com/serde-rs/json",
    },
    LibraryInfo {
        name: "base64",
        version: "0.22.1",
        license: "MIT OR Apache-2.0",
        scope: "共通",
        purpose: "アイコン画像および配列定義データの Base64 エンコード",
        copyright: "Alice Maz & Marshall Pierce",
        url: "https://github.com/marshallpierce/rust-base64",
    },
    LibraryInfo {
        name: "image",
        version: "0.25.10",
        license: "MIT OR Apache-2.0",
        scope: "共通",
        purpose: "アプリアイコン（.ico）のデコード",
        copyright: "The image-rs Developers",
        url: "https://github.com/image-rs/image",
    },
    LibraryInfo {
        name: "windows-sys",
        version: "0.101.0",
        license: "MIT OR Apache-2.0",
        scope: "Windows",
        purpose: "Win32 API バインディング（フック・IME・通知領域・レジストリ等）",
        copyright: "Microsoft Corporation",
        url: "https://github.com/microsoft/windows-rs",
    },
    LibraryInfo {
        name: "embed-resource",
        version: "3.0.12",
        license: "MIT",
        scope: "Windows (ビルド時)",
        purpose: "Windows 実行ファイルへのアイコンおよびバージョン情報リソース埋め込み",
        copyright: "nabijaczleweli & contributors",
        url: "https://github.com/nabijaczleweli/rust-embed-resource",
    },
    LibraryInfo {
        name: "tray-icon",
        version: "0.21.3",
        license: "MIT OR Apache-2.0",
        scope: "macOS",
        purpose: "macOS メニューバー常駐アイコンおよびメニュー制御",
        copyright: "Tauri Programme within The Commons Conservancy",
        url: "https://github.com/tauri-apps/tray-icon",
    },
    LibraryInfo {
        name: "rfd",
        version: "0.16.0",
        license: "MIT",
        scope: "macOS",
        purpose: "macOS ネイティブのファイル選択・保存ダイアログ",
        copyright: "Bartłomiej Maryńczak",
        url: "https://github.com/PolyMeilex/rfd",
    },
    LibraryInfo {
        name: "objc2",
        version: "0.6.5",
        license: "MIT",
        scope: "macOS",
        purpose: "Objective-C ランタイム連携",
        copyright: "Mads Marquart & contributors",
        url: "https://github.com/madsmtm/objc2",
    },
    LibraryInfo {
        name: "objc2-app-kit",
        version: "0.3.2",
        license: "Zlib OR Apache-2.0 OR MIT",
        scope: "macOS",
        purpose: "macOS AppKit API バインディング",
        copyright: "Mads Marquart & contributors",
        url: "https://github.com/madsmtm/objc2",
    },
];

const NOTICES: &[LicenseNotice] = &[
    LicenseNotice {
        title: "WHATWG Encoding Standard データ（encoding_rs 経由）",
        license: "BSD-3-Clause",
        scope: "共通",
        crates: "encoding_rs",
        url: "https://github.com/hsivonen/encoding_rs",
        text: "Copyright © WHATWG (Apple, Google, Mozilla, Microsoft).\n\n\
Redistribution and use in source and binary forms, with or without\n\
modification, are permitted provided that the following conditions are met:\n\n\
1. Redistributions of source code must retain the above copyright notice, this\n\
   list of conditions and the following disclaimer.\n\n\
2. Redistributions in binary form must reproduce the above copyright notice,\n\
   this list of conditions and the following disclaimer in the documentation\n\
   and/or other materials provided with the distribution.\n\n\
3. Neither the name of the copyright holder nor the names of its\n\
   contributors may be used to endorse or promote products derived from\n\
   this software without specific prior written permission.\n\n\
THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS \"AS IS\"\n\
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE\n\
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE\n\
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE\n\
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL\n\
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR\n\
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER\n\
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,\n\
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE\n\
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.",
    },
    LicenseNotice {
        title: "Tao ウィンドウ管理ライブラリ",
        license: "Apache-2.0",
        scope: "共通",
        crates: "tao",
        url: "https://www.apache.org/licenses/LICENSE-2.0",
        text: "Copyright 2021-2023 The Tauri Programme in the Commons Conservancy\n\
Copyright The winit contributors\n\n\
Licensed under the Apache License, Version 2.0 (the \"License\");\n\
you may not use this file except in compliance with the License.\n\
You may obtain a copy of the License at\n\n\
    https://www.apache.org/licenses/LICENSE-2.0\n\n\
Unless required by applicable law or agreed to in writing, software\n\
distributed under the License is distributed on an \"AS IS\" BASIS,\n\
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.\n\
See the License for the specific language governing permissions and\n\
limitations under the License.",
    },
    LicenseNotice {
        title: "ICU4X / Unicode データ（wry・url 経由）",
        license: "Unicode-3.0",
        scope: "共通",
        crates: "icu_collections, icu_locale_core, icu_normalizer, icu_normalizer_data, icu_properties, icu_properties_data, icu_provider, litemap, potential_utf, tinystr, writeable, yoke, zerofrom, zerotrie, zerovec, unicode-ident",
        url: "https://github.com/unicode-org/icu4x",
        text: "UNICODE LICENSE V3\n\n\
COPYRIGHT AND PERMISSION NOTICE\n\n\
Copyright © 2020-2024 Unicode, Inc.\n\n\
NOTICE TO USER: Carefully read the following legal agreement. BY\n\
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR\n\
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE\n\
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT\n\
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.\n\n\
Permission is hereby granted, free of charge, to any person obtaining a\n\
copy of data files and any associated documentation (the \"Data Files\") or\n\
software and any associated documentation (the \"Software\") to deal in the\n\
Data Files or Software without restriction, including without limitation\n\
the rights to use, copy, modify, merge, publish, distribute, and/or sell\n\
copies of the Data Files or Software, and to permit persons to whom the\n\
Data Files or Software are furnished to do so, provided that either (a)\n\
this copyright and permission notice appear with all copies of the Data\n\
Files or Software, or (b) this copyright and permission notice appear in\n\
associated Documentation.\n\n\
THE DATA FILES AND SOFTWARE ARE PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY\n\
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF\n\
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF\n\
THIRD PARTY RIGHTS.\n\n\
IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE\n\
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,\n\
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,\n\
WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION,\n\
ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA\n\
FILES OR SOFTWARE.\n\n\
Except as contained in this notice, the name of a copyright holder shall\n\
not be used in advertising or otherwise to promote the sale, use or other\n\
dealings in these Data Files or Software without prior written\n\
authorization of the copyright holder.\n\n\
SPDX-License-Identifier: Unicode-3.0\n\n\
Portions of ICU4X may have been adapted from ICU4C and/or ICU4J.\n\
ICU 1.8.1 to ICU 57.1 © 1995-2016 International Business Machines Corporation and others.",
    },
    LicenseNotice {
        title: "zlib-rs（image / png / flate2 経由）",
        license: "Zlib",
        scope: "共通",
        crates: "zlib-rs",
        url: "https://github.com/trifectatechfoundation/zlib-rs",
        text: "(C) 2024 Trifecta Tech Foundation\n\n\
This software is provided 'as-is', without any express or implied\n\
warranty. In no event will the authors be held liable for any damages\n\
arising from the use of this software.\n\n\
Permission is granted to anyone to use this software for any purpose,\n\
including commercial applications, and to alter it and redistribute it\n\
freely, subject to the following restrictions:\n\n\
1. The origin of this software must not be misrepresented; you must not\n\
   claim that you wrote the original software. If you use this software\n\
   in a product, an acknowledgment in the product documentation would be\n\
   appreciated but is not required.\n\n\
2. Altered source versions must be plainly marked as such, and must not be\n\
   misrepresented as being the original software.\n\n\
3. This notice may not be removed or altered from any source distribution.",
    },
    LicenseNotice {
        title: "option-ext（macOS 版のみ、dirs 経由）",
        license: "MPL-2.0",
        scope: "macOS",
        crates: "option-ext 0.2.0",
        url: "https://github.com/soc/option-ext",
        text: "This software includes the option-ext crate on macOS builds,\n\
which is licensed under the Mozilla Public License, v. 2.0 (MPL-2.0).\n\n\
The source code for option-ext is available at:\n\
    https://github.com/soc/option-ext\n\n\
A copy of the Mozilla Public License, v. 2.0 can be obtained at:\n\
    https://mozilla.org/MPL/2.0/",
    },
    LicenseNotice {
        title: "その他の推移的依存クレート（MIT / Apache-2.0 / BSD-3-Clause / Zlib 等）",
        license: "MIT / Apache-2.0 / BSD-3-Clause / Zlib / 0BSD / Unlicense / CC0-1.0",
        scope: "共通・各 OS",
        crates: "webview2-com, winreg, dpi, http, url, idna, png, flate2, moxcms, pxfm, raw-window-handle, keyboard-types, parking_lot, crossbeam-channel, core-foundation, core-graphics, muda, dirs 等",
        url: "https://github.com/forestail/Kikyo2/blob/main/Cargo.lock",
        text: "Kikyo2 は上記の主要クレートおよびそれらの依存クレート（Cargo.lock に記録された各オープンソースライブラリ）を使用しています。\n\
各クレートのライセンスは主に MIT、Apache-2.0、BSD-3-Clause、Unicode-3.0、Zlib、0BSD、Unlicense、CC0-1.0（macOS 向けでは MPL-2.0 を含む）です。\n\
完全な依存関係とバージョン一覧はリポジトリの Cargo.lock を参照してください。",
    },
];

pub fn info() -> Value {
    let os = if cfg!(windows) {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else {
        std::env::consts::OS
    };
    let platform = format!("{os} ({})", std::env::consts::ARCH);
    let runtime_note = if cfg!(windows) {
        "設定画面の表示に Microsoft Edge WebView2 Runtime を使用します。"
    } else {
        "設定画面の表示に Apple WebKit（WKWebView）を使用します。"
    };
    let libraries: Vec<Value> = LIBRARIES
        .iter()
        .map(|lib| {
            json!({
                "name": lib.name,
                "version": lib.version,
                "license": lib.license,
                "scope": lib.scope,
                "purpose": lib.purpose,
                "copyright": lib.copyright,
                "url": lib.url,
            })
        })
        .collect();
    let notices: Vec<Value> = NOTICES
        .iter()
        .map(|notice| {
            json!({
                "title": notice.title,
                "license": notice.license,
                "scope": notice.scope,
                "crates": notice.crates,
                "url": notice.url,
                "text": notice.text,
            })
        })
        .collect();
    json!({
        "name": "桔梗 (Kikyo2)",
        "version": env!("CARGO_PKG_VERSION"),
        "platform": platform,
        "author": "forestailjp@gmail.com",
        "copyright": "Copyright (c) 2026 forestail",
        "license": env!("CARGO_PKG_LICENSE"),
        "licenseText": MIT_LICENSE_TEXT,
        "repository": REPOSITORY_URL,
        "legacyRepository": LEGACY_REPOSITORY_URL,
        "runtimeNote": runtime_note,
        "layoutNote": "同梱されている各配列定義ファイル（layout/）は、それぞれの配列考案者による公開仕様に基づいています。出典は各定義ファイルの冒頭コメントを参照してください。",
        "libraries": libraries,
        "notices": notices,
    })
}

pub fn is_allowed_url(url: &str) -> bool {
    if !url.starts_with("https://") {
        return false;
    }
    url == REPOSITORY_URL
        || url == LEGACY_REPOSITORY_URL
        || LIBRARIES.iter().any(|lib| lib.url == url)
        || NOTICES.iter().any(|notice| notice.url == url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_matches_package_version_and_mit_license() {
        let data = info();
        assert_eq!(data["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(data["author"], "forestailjp@gmail.com");
        assert_eq!(data["license"], "MIT");
        assert_eq!(data["repository"], "https://github.com/forestail/Kikyo2");
        let text = data["licenseText"].as_str().unwrap();
        assert!(text.contains("MIT License"));
        assert!(text.contains("Copyright (c) 2026 forestail"));
    }

    #[test]
    fn all_direct_dependencies_are_listed() {
        let manifests = [
            include_str!("../Cargo.toml"),
            include_str!("../../kikyo-core/Cargo.toml"),
        ];
        let listed: std::collections::HashSet<&str> = LIBRARIES.iter().map(|l| l.name).collect();
        for manifest in manifests {
            let mut in_deps = false;
            for raw in manifest.lines() {
                let line = raw.trim();
                if line.starts_with('[') && line.ends_with(']') {
                    in_deps = line.contains("dependencies");
                    continue;
                }
                if !in_deps || line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let Some((name, _)) = line.split_once('=') else {
                    continue;
                };
                let name = name.trim();
                if name == "kikyo-core" {
                    continue;
                }
                assert!(
                    listed.contains(name),
                    "direct dependency `{name}` is missing from about::LIBRARIES"
                );
            }
        }
    }

    #[test]
    fn allowed_urls_reject_arbitrary_or_non_https_targets() {
        assert!(is_allowed_url("https://github.com/forestail/Kikyo2"));
        assert!(is_allowed_url("https://github.com/hsivonen/encoding_rs"));
        assert!(is_allowed_url(
            "https://www.apache.org/licenses/LICENSE-2.0"
        ));
        assert!(!is_allowed_url("https://example.com"));
        assert!(!is_allowed_url("http://github.com/forestail/Kikyo2"));
        assert!(!is_allowed_url("file:///C:/Windows/notepad.exe"));
        assert!(!is_allowed_url("javascript:alert(1)"));
    }
}
