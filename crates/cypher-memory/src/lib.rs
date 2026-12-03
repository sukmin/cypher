//! Claude Code 메모리(CLAUDE.md 계층 + 자동 메모리)를 찾고, 읽고, 점검하는 코어.
//!
//! Lorellin(https://github.com/serivires/lorellin)의 코어를 저자의 허락을 받아 옮겨 왔다. 화면(egui)과
//! 명령줄 도구, Claude로 검토(`claude -p`), JSON 묶음 내보내기는 옮기지 않았다. 화면은 Cypher의 "메모리 관리" 항목이 맡는다.
//! 화면과 분리되어 있어 단위 시험이 임시 폴더 안에서만 돈다(실제 `~/.claude`는 건드리지 않는다).

pub mod analysis;
pub mod archive;
pub mod audit;
pub mod automem;
pub mod backup;
pub mod change;
pub mod discover;
pub mod frontmatter;
pub mod fsutil;
pub mod imports;
pub mod locations;
pub mod markdown;
pub mod memfolder;
pub mod memindex;
pub mod paths;
pub mod rules;
pub mod search;
pub mod settings;
pub mod tooling;
pub mod usage;
pub mod wording;
