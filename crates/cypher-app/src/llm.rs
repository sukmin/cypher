//! 로컬 LLM 항목의 엔진(llama.cpp)·모델 파일·모델 서버. 대화와 도구는 `llm_agent.rs`가 한다.
//!
//! - Claude Code와는 아무것도 함께 쓰지 않는다: `claude` 프로그램을 부르지 않고 `~/.claude`의 설정·로그인·기록을 읽거나 쓰지 않는다.
//! - 엔진은 `cypher.exe` 옆의 `cypher-llm` 폴더(배포 묶음에 들어 있다)에서 찾고, 없으면 사용자가 버튼을 누를 때 GitHub에서 받아
//!   sha256을 확인한 뒤 `%LOCALAPPDATA%\cypher\llm\engine\<판>`에 푼다. Vulkan 판이라 NVIDIA·AMD·Intel 그래픽에서 돌고, 그래픽 장치가 없으면 CPU로 돈다.
//! - 모델은 싣지 않는다. 사용자가 고른 것만 받는다. 추천 모델(`CATALOG`)은 정해 둔 판에서, 인기 목록과 검색의 모델(`llm_hub.rs`)은
//!   허깅페이스가 알려 준 판에서 받고, 크기와 sha256을 확인한다. 받다 멈추면 이어 받는다.
//! - 서버(`llama-server`)는 하나만 띄운다: 127.0.0.1의 빈 포트에, 실행할 때마다 새로 만든 키로. 앱이 어떻게 끝나든 함께 끝나게 묶고(Job),
//!   한동안 쓰지 않으면 내려 그래픽 메모리를 돌려준다. 모델 서버는 인터넷에 나가지 않는다(`--offline`).

use crate::java_ide::unzip;
use crate::llm_hub;
use crate::rust_ide::{blocking, err, job, lock, CREATE_NO_WINDOW};
use cypher_core::llm::{self as core, Device};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

// ───────────────────────── 엔진과 모델의 고정 표 ─────────────────────────

/// 엔진 폴더의 이름(`cypher.exe` 옆). 업데이트가 통째로 바꾼다(`update.rs`의 `FOLDERS`).
pub const FOLDER: &str = "cypher-llm";
const PROGRAM: &str = "llama-server.exe";

/// 받아 쓰는 llama.cpp의 판·주소·크기·sha256(2026-12-26에 GitHub 릴리즈의 값과 받은 파일로 확인).
pub const ENGINE_VERSION: &str = "b13718";
const ENGINE_URL: &str = "https://github.com/ggml-org/llama.cpp/releases/download/b13718/llama-b13718-bin-win-vulkan-x64.zip";
const ENGINE_SIZE: u64 = 31_191_918;
const ENGINE_SHA256: &str = "5d23e70dfc05201518b05ec7d5b3f475c8a068febf9faf86e79d6d717597f5af";
const MAX_ENGINE: u64 = 400 << 20;
/// 한 응답에서 생각에 쓸 토큰의 한도.
const MAX_THINK: &str = "2048";

struct FixedFile {
    path: &'static str,
    size: u64,
    sha256: &'static str,
}

/// 추천 모델 하나.
struct Fixed {
    id: &'static str,
    name: &'static str,
    maker: &'static str,
    /// 허깅페이스 저장소와 판.
    repo: &'static str,
    revision: &'static str,
    /// 나뉜 모델이면 여럿(첫 파일을 연다).
    files: &'static [FixedFile],
    license: &'static str,
    note: &'static str,
    /// 전문가 혼합(MoE) 모델: 그래픽 메모리를 넘쳐 일부를 CPU로 돌려도 쓸 만하다.
    sparse: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelFile {
    /// 저장소 안의 경로. 저장하는 이름은 마지막 조각.
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

/// 받을 수 있거나 받은 모델 하나.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub maker: String,
    pub repo: String,
    pub revision: String,
    pub files: Vec<ModelFile>,
    pub license: String,
    pub note: String,
    pub sparse: bool,
    /// 모델 폴더 안에서 파일을 두는 폴더. 추천 모델은 빈 글(바로 그 폴더).
    pub folder: String,
    /// 어느 저장소의 어떤 크기인지(툴팁).
    pub detail: String,
}

impl From<&Fixed> for Model {
    fn from(fixed: &Fixed) -> Model {
        Model {
            id: fixed.id.into(),
            name: fixed.name.into(),
            maker: fixed.maker.into(),
            repo: fixed.repo.into(),
            revision: fixed.revision.into(),
            files: fixed.files.iter().map(|file| ModelFile { path: file.path.into(), size: file.size, sha256: file.sha256.into() }).collect(),
            license: fixed.license.into(),
            note: fixed.note.into(),
            sparse: fixed.sparse,
            folder: String::new(),
            detail: fixed.repo.into(),
        }
    }
}

impl Model {
    fn size(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }
    fn file_name(&self, index: usize) -> &str {
        self.files[index].path.rsplit('/').next().unwrap_or(&self.files[index].path)
    }
    /// `dir`(모델 폴더)에서 이 모델의 파일이 놓이는 곳.
    fn home(&self, dir: &Path) -> PathBuf {
        if self.folder.is_empty() { dir.to_path_buf() } else { dir.join(&self.folder) }
    }
    fn page(&self) -> String {
        format!("https://huggingface.co/{}", self.repo)
    }
}

/// 배포 묶음에 넣는 기본 모델.
pub const DEFAULT_MODEL: &str = "qwen3.5-4b";

/// 고를 수 있는 모델: 기본 모델과, 허깅페이스에서 많이 받는 것 가운데 만든 곳이 분명하고 도구를 쓸 줄 아는 것.
/// 2026-12-26에 허깅페이스 API로 판·크기·sha256·라이선스를 확인했다. 크기가 작은 것부터 적는다.
const CATALOG: &[Fixed] = &[
    Fixed {
        id: DEFAULT_MODEL,
        name: "Qwen3.5 4B",
        maker: "Alibaba",
        repo: "unsloth/Qwen3.5-4B-GGUF",
        revision: "e87f176479d0855a907a41277aca2f8ee7a09523",
        files: &[FixedFile { path: "Qwen3.5-4B-UD-IQ3_XXS.gguf", size: 1_949_047_968, sha256: "00aab66a2359a9afc52f0ab757e61f9be1656e6fcaba8468bd95579a8b2cbc40" }],
        license: "Apache 2.0",
        note: "작고 빠름. 간단한 질문과 작은 수정",
        sparse: false,
    },
    Fixed {
        id: "gemma-4-e4b",
        name: "Gemma 4 E4B",
        maker: "Google",
        repo: "google/gemma-4-E4B-it-qat-q4_0-gguf",
        revision: "4b4a2c1d584be7264f87aac328a1bc739ce81b6c",
        files: &[FixedFile { path: "gemma-4-E4B_q4_0-it.gguf", size: 5_154_941_280, sha256: "676c35070db6dbe52f93e9c864ee0fba4eddea94b9c875d9cb10daff453fbaee" }],
        license: "Apache 2.0",
        note: "노트북에도 맞는 크기",
        sparse: false,
    },
    Fixed {
        id: "qwen3.5-9b",
        name: "Qwen3.5 9B",
        maker: "Alibaba",
        repo: "unsloth/Qwen3.5-9B-GGUF",
        revision: "3885219b6810b007914f3a7950a8d1b469d598a5",
        files: &[FixedFile { path: "Qwen3.5-9B-Q4_K_M.gguf", size: 5_680_522_464, sha256: "03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8" }],
        license: "Apache 2.0",
        note: "기본 모델보다 정확함",
        sparse: false,
    },
    Fixed {
        id: "ornith-1.5-9b",
        name: "Ornith 1.5 9B",
        maker: "Ornith AI",
        repo: "ornith-ai/Ornith-1.5-9B-GGUF",
        revision: "abdd624b12ebf020b767fff532ff44fe552b28c3",
        files: &[FixedFile { path: "Ornith-1.5-9B-Q4_K_M.gguf", size: 5_780_090_816, sha256: "70c112196e0b7023803c9762752e46d29e612a92c83f995bc3ba1ceb07e8fab6" }],
        license: "MIT",
        note: "코딩 작업용",
        sparse: false,
    },
    Fixed {
        id: "gemma-4-12b",
        name: "Gemma 4 12B",
        maker: "Google",
        repo: "google/gemma-4-12B-it-qat-q4_0-gguf",
        revision: "29d097773436b69ff9feafd636ab4cf873786537",
        files: &[FixedFile { path: "gemma-4-12b-it-qat-q4_0.gguf", size: 6_975_879_296, sha256: "93567e57a8fe10b23569b9d9ec38cd005deedf71e29477c421a4b83f418a538b" }],
        license: "Apache 2.0",
        note: "그래픽 메모리 12GB용",
        sparse: false,
    },
    Fixed {
        id: "gpt-oss-20b",
        name: "gpt-oss 20B",
        maker: "OpenAI",
        repo: "ggml-org/gpt-oss-20b-GGUF",
        revision: "41e8a94d15d62070b36cf4553a0250717ecf46b8",
        files: &[FixedFile { path: "gpt-oss-20b-MXFP4.gguf", size: 12_109_566_624, sha256: "27cd6c432c7672cb812a92f611cf3ba7bbc35928262bb1e1253ff4ee6ae35901" }],
        license: "Apache 2.0",
        note: "그래픽 메모리 16GB용",
        sparse: true,
    },
    Fixed {
        id: "gemma-4-26b",
        name: "Gemma 4 26B A4B",
        maker: "Google",
        repo: "google/gemma-4-26B-A4B-it-qat-q4_0-gguf",
        revision: "d1c082be9cf3c8a514acf63b8761f4b41935842e",
        files: &[FixedFile { path: "gemma-4-26B_q4_0-it.gguf", size: 14_439_363_584, sha256: "3eca3b8f6d7baf218a7dd6bba5fb59a56ee25fe2d567b6f5f589b4f697eca51d" }],
        license: "Apache 2.0",
        note: "크기에 비해 빠름",
        sparse: true,
    },
    Fixed {
        id: "muse-glimmer-1.5-30b",
        name: "Muse Glimmer 1.5 30B",
        maker: "Meta",
        repo: "meta-models/Muse-Glimmer-1.5-30B-GGUF",
        revision: "916bf4e6737f6e99751310a7d4c569f21da516aa",
        files: &[FixedFile { path: "Muse-Glimmer-1.5-30B-INT4-Q4_K.gguf", size: 15_686_273_440, sha256: "ded20b3bb3e98b9872a53e6e4c59b4b2e4c77d793c9559ac5c534d415addeb91" }],
        license: "Apache 2.0",
        note: "그래픽 메모리 24GB용",
        sparse: false,
    },
    Fixed {
        id: "qwen3.8-27b",
        name: "Qwen3.8 27B",
        maker: "Alibaba",
        repo: "unsloth/Qwen3.8-27B-GGUF",
        revision: "4af51b3542f775b0a8e4b310bfb3f17e01c306c9",
        files: &[FixedFile { path: "Qwen3.8-27B-UD-Q4_K_M.gguf", size: 16_564_259_744, sha256: "1bce504dfecd84153666928a41d8a66706f0158d3a317bc5196b72819d7dc529" }],
        license: "Apache 2.0",
        note: "코딩에 강함. 그래픽 메모리 24GB용",
        sparse: false,
    },
    Fixed {
        id: "inkling-2-mini",
        name: "Inkling 2 Mini",
        maker: "Thinking Machines",
        repo: "unsloth/Inkling-2-Mini-GGUF",
        revision: "8078d149286eec7193795413b9e0643da6d11fa1",
        files: &[FixedFile { path: "Inkling-2-Mini-UD-Q4_K_M.gguf", size: 16_610_544_608, sha256: "78fcedcf93c5d1bfe83e225513b71392bb52259be0eaa5f8899c856a2e5834ae" }],
        license: "Apache 2.0",
        note: "크기에 비해 빠름. 메모리 32GB용",
        sparse: true,
    },
    Fixed {
        id: "qwen4-35b",
        name: "Qwen4 35B A3B",
        maker: "Alibaba",
        repo: "unsloth/Qwen4-35B-A3B-GGUF",
        revision: "3260a77d6f04ad2a5b227b1915b6a1d148140fad",
        files: &[
            FixedFile { path: "UD-Q2_K_XL/Qwen4-35B-A3B-UD-Q2_K_XL-00001-of-00002.gguf", size: 16_161_538_144, sha256: "f24fad17c2c44302e95b501338790ab60b71da283e91460c4222a420cf01d406" },
            FixedFile { path: "UD-Q2_K_XL/Qwen4-35B-A3B-UD-Q2_K_XL-00002-of-00002.gguf", size: 11_520_258_240, sha256: "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4" },
        ],
        license: "Apache 2.0",
        note: "크기에 비해 빠름. 메모리 32GB 이상",
        sparse: true,
    },
];

static FIXED: LazyLock<Vec<Model>> = LazyLock::new(|| CATALOG.iter().map(Model::from).collect());

/// 인기 목록이나 검색에서 골라 받은(받고 있는) 모델의 기록. 추천 모델은 표에 있으므로 적지 않는다.
fn records() -> Vec<Model> {
    let read = || -> Option<Vec<Model>> { serde_json::from_slice(&fs::read(local_dir().ok()?.join("fetched.json")).ok()?).ok() };
    read().unwrap_or_default().into_iter().filter(llm_hub::is_safe).collect()
}

fn change_records(change: impl FnOnce(&mut Vec<Model>)) -> Result<(), String> {
    static WRITING: Mutex<()> = Mutex::new(());
    let _one = lock(&WRITING);
    let mut now = records();
    change(&mut now);
    let dir = local_dir()?;
    fs::create_dir_all(&dir).map_err(err)?;
    crate::memo::write_safely(&dir.join("fetched.json"), &serde_json::to_vec_pretty(&now).map_err(err)?)
}

/// 화면에 보인 인기 목록과 검색 결과. 화면은 id만 보내므로, 여기 있는 것만 받을 수 있다.
static OFFERS: LazyLock<Mutex<HashMap<String, Model>>> = LazyLock::new(Default::default);

fn offer(models: &[Model]) {
    let mut offers = lock(&OFFERS);
    if offers.len() > 1000 {
        offers.clear();
    }
    offers.extend(models.iter().map(|model| (model.id.clone(), model.clone())));
}

/// 추천 모델이거나 앞서 고른 모델.
fn catalog(id: &str) -> Option<Model> {
    FIXED.iter().find(|model| model.id == id).cloned().or_else(|| records().into_iter().find(|model| model.id == id))
}

// ───────────────────────── 폴더와 설정 ─────────────────────────

/// 엔진과 받은 모델을 두는 곳(`%LOCALAPPDATA%\cypher\llm`). 시험에서는 `CYPHER_LLM_HOME`으로 옮긴다.
fn local_dir() -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("CYPHER_LLM_HOME") {
        return Ok(PathBuf::from(dir));
    }
    Ok(crate::data_dir().ok_or("LOCALAPPDATA 폴더를 찾지 못했습니다.")?.join("llm"))
}

/// 설정과 대화를 두는 곳(`%APPDATA%\cypher\llm`).
pub fn user_dir() -> Result<PathBuf, String> {
    let dir = crate::user_dir().join("llm");
    fs::create_dir_all(&dir).map_err(err)?;
    Ok(dir)
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    /// 사용자가 고른 모델 폴더. 비어 있으면 앱의 폴더.
    folder: String,
    /// 새 대화에 쓸 모델(마지막으로 고른 것).
    model: String,
    /// 컨텍스트 크기(토큰). 0이면 기본값.
    context: u64,
}

const DEFAULT_CONTEXT: u64 = 32_768;
const CONTEXTS: [u64; 5] = [8_192, 16_384, 32_768, 65_536, 131_072];

fn settings() -> Settings {
    user_dir().ok().and_then(|dir| fs::read(dir.join("settings.json")).ok()).and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

fn save_settings(change: impl FnOnce(&mut Settings)) -> Result<(), String> {
    static WRITING: Mutex<()> = Mutex::new(());
    let _one = lock(&WRITING);
    let mut now = settings();
    change(&mut now);
    crate::memo::write_safely(&user_dir()?.join("settings.json"), &serde_json::to_vec_pretty(&now).map_err(err)?)
}

pub fn default_model() -> String {
    Some(settings().model).filter(|model| !model.is_empty()).unwrap_or_else(|| DEFAULT_MODEL.into())
}

pub fn context_size() -> u64 {
    Some(settings().context).filter(|size| CONTEXTS.contains(size)).unwrap_or(DEFAULT_CONTEXT)
}

/// 모델을 받는 폴더: 사용자가 고른 곳, 없으면 앱의 폴더.
fn model_folder() -> Result<PathBuf, String> {
    let chosen = settings().folder;
    if chosen.is_empty() { Ok(local_dir()?.join("models")) } else { Ok(PathBuf::from(chosen)) }
}

/// 실행 파일의 위쪽 폴더들에서 `name` 폴더를 찾는다. 개발 빌드는 `target` 폴더까지 올라간다.
fn beside(name: &str, has: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let depth = if cfg!(debug_assertions) { 4 } else { 1 };
    exe.ancestors().skip(1).take(depth).map(|dir| dir.join(name)).find(|dir| has(dir))
}

fn engine_dir() -> Option<PathBuf> {
    let has = |dir: &Path| dir.join(PROGRAM).is_file();
    beside(FOLDER, has).or_else(|| local_dir().ok().map(|dir| dir.join("engine").join(ENGINE_VERSION)).filter(|dir| has(dir)))
}

/// 이 폴더가 온전한 엔진인지(업데이트가 남긴 폴더를 되돌릴 때 본다).
pub fn is_engine(dir: &Path) -> bool {
    dir.join(PROGRAM).is_file() && dir.join("llama.dll").is_file()
}

/// 목록의 모델이 온전히 있는 폴더(모든 파일이 있고 크기가 맞다).
fn catalog_place(model: &Model) -> Option<PathBuf> {
    let whole = |dir: &Path| {
        let dir = model.home(dir);
        (0..model.files.len()).all(|index| fs::metadata(dir.join(model.file_name(index))).is_ok_and(|meta| meta.is_file() && meta.len() == model.files[index].size))
    };
    model_folder()
        .ok()
        .filter(|dir| whole(dir))
        .or_else(|| local_dir().ok().map(|dir| dir.join("models")).filter(|dir| whole(dir)))
        .map(|dir| model.home(&dir))
}

/// 폴더에서 사용자가 받아 둔 모델 파일(`*.gguf`)을 찾는다. 나뉜 모델은 첫 파일만, 그림 읽기용 덧붙임 파일(mmproj)은 뺀다.
fn own_models(root: &Path) -> Vec<(PathBuf, u64)> {
    const MAX_FOUND: usize = 200;
    const MAX_SEEN: usize = 20_000;
    let mut found = Vec::new();
    let mut seen = 0;
    let mut pending = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = pending.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            seen += 1;
            if seen > MAX_SEEN || found.len() >= MAX_FOUND {
                return found;
            }
            let Ok(kind) = entry.file_type() else { continue };
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if kind.is_dir() {
                if depth < 4 && !name.starts_with('.') {
                    pending.push((entry.path(), depth + 1));
                }
            } else if is_model_name(&name) {
                // 여러 조각으로 나뉜 모델은 모두 더한 크기다. 조각이 빠졌으면 열 수 없으므로 보이지 않는다.
                if let Some(size) = pieces(&entry.path()).iter().map(|path| fs::metadata(path).ok().map(|meta| meta.len())).sum::<Option<u64>>() {
                    found.push((entry.path(), size));
                }
            }
        }
    }
    found.sort();
    found
}

/// 그 모델을 이루는 파일들: `이름-00001-of-00003.gguf`면 셋, 아니면 그 파일 하나.
fn pieces(path: &Path) -> Vec<PathBuf> {
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let split = name.get(..name.len().saturating_sub(5)).and_then(|stem| stem.rsplit_once("-of-")).and_then(|(head, count)| Some((head.strip_suffix("-00001")?, count, count.parse::<u32>().ok()?)));
    match split {
        Some((head, count, total)) if count.len() == 5 && (1..=1000).contains(&total) => (1..=total).map(|n| path.with_file_name(format!("{head}-{n:05}-of-{count}.gguf"))).collect(),
        _ => vec![path.to_path_buf()],
    }
}

/// 열 수 있는 모델 파일의 이름인지(소문자).
fn is_model_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".gguf") else { return false };
    let part = stem.rsplit_once("-of-").and_then(|(head, _)| head.rsplit_once('-')).map(|(_, number)| number);
    !stem.starts_with("mmproj") && !stem.contains("-mmproj") && part.is_none_or(|number| number.parse::<u32>().map_or(true, |n| n == 1))
}

/// 모델의 번호(목록의 id이거나 사용자의 파일 경로)로 열 파일과 이름을 찾는다. 경로는 모델 폴더에서 찾은 것만 받는다.
fn locate(id: &str) -> Result<(PathBuf, String), String> {
    if let Some(model) = catalog(id) {
        let dir = catalog_place(&model).ok_or_else(|| format!("{} 모델을 아직 다운로드하지 않았습니다.", model.name))?;
        return Ok((dir.join(model.file_name(0)), model.name.clone()));
    }
    let wanted = Path::new(id);
    let known = own_models(&model_folder()?).into_iter().map(|(path, _)| path).find(|path| crate::paths::same_place(path, wanted));
    let path = known.ok_or_else(|| format!("모델 파일을 찾을 수 없습니다: {id}"))?;
    let name = path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
    Ok((path, name))
}

/// 화면에 보일 모델 이름.
pub fn model_name(id: &str) -> String {
    // 받았다가 지운 모델은 기록이 없으므로 저장소의 이름으로 보인다.
    let gone = || id.strip_prefix("hf:").and_then(|rest| rest.split(':').next()).map(llm_hub::title);
    catalog(id).map(|model| model.name).or_else(gone).unwrap_or_else(|| Path::new(id).file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default())
}

/// 그 폴더가 있는 드라이브에 남은 바이트.
fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let place = dir.ancestors().find(|dir| dir.is_dir())?;
    let wide: Vec<u16> = place.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    // SAFETY: 널로 끝나는 경로와, 살아 있는 변수의 자리를 넘긴다.
    unsafe { GetDiskFreeSpaceExW(windows::core::PCWSTR(wide.as_ptr()), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

// ───────────────────────── 상태 ─────────────────────────

#[derive(Serialize)]
pub struct ModelView {
    id: String,
    name: String,
    maker: String,
    size: u64,
    license: String,
    note: String,
    detail: String,
    page: String,
    /// 받아 둔 파일(없으면 받지 않은 것).
    path: Option<String>,
    /// 받다 만 바이트.
    partial: u64,
    /// 이 PC에서 어떻게 돌지: "gpu"(그래픽 메모리에 다 들어감), "mixed"(일부를 CPU로), "slow"(대부분 CPU로), "no"(메모리 부족).
    /// 엔진이 없으면 그래픽 장치를 알 수 없어 빈 글이다.
    fit: &'static str,
    builtin: bool,
    /// 앱에서 지울 수 있는지(앱이 받은 것만).
    removable: bool,
    /// 받는 중.
    fetching: bool,
}

#[derive(Serialize)]
pub struct LlmState {
    engine: bool,
    engine_size: u64,
    engine_fetching: bool,
    models: Vec<ModelView>,
    folder: String,
    custom_folder: bool,
    disk_free: Option<u64>,
    devices: Vec<Device>,
    memory: u64,
    selected: String,
    context: u64,
    contexts: [u64; 5],
    /// 지금 메모리에 올라 있는 모델.
    loaded: Option<String>,
    /// 인기 목록을 받은 때(유닉스 시각, 초. 없으면 0)와, 오래돼 새로 받아야 하는지.
    hub_at: u64,
    hub_old: bool,
}

/// 이 PC에서 돌 만한지 어림한다. 모델 파일에 컨텍스트와 계산에 쓰는 몫을 더해 견준다.
fn fit(size: u64, sparse: bool, gpu: u64, memory: u64) -> &'static str {
    let need = size + size / 10 + (3 << 29);
    if gpu >= need {
        "gpu"
    } else if gpu + memory / 4 * 3 >= need {
        if sparse { "mixed" } else { "slow" }
    } else {
        "no"
    }
}

/// 이 PC가 모델에 쓸 수 있는 것.
struct Machine {
    /// 엔진이 있어 그래픽 장치를 아는지.
    known: bool,
    gpu: u64,
    memory: u64,
}

impl Machine {
    fn look(fresh: bool) -> (Machine, Vec<Device>) {
        let devices = devices(fresh);
        let mut system = sysinfo::System::new();
        system.refresh_memory();
        // 여러 장이면 가장 큰 것으로 어림한다.
        let gpu = devices.iter().map(|device| device.total).max().unwrap_or(0);
        (Machine { known: engine_dir().is_some(), gpu, memory: system.total_memory() }, devices)
    }
    fn fit(&self, size: u64, sparse: bool) -> &'static str {
        fit(size, sparse, self.gpu, self.memory)
    }
    fn shown_fit(&self, size: u64, sparse: bool) -> &'static str {
        if self.known { self.fit(size, sparse) } else { "" }
    }
    fn view(&self, model: &Model, folder: &Path) -> ModelView {
        let place = catalog_place(model);
        let partial = if place.is_some() { 0 } else { partial_size(model, folder) };
        ModelView {
            id: model.id.clone(),
            name: model.name.clone(),
            maker: model.maker.clone(),
            size: model.size(),
            license: model.license.clone(),
            note: model.note.clone(),
            detail: model.detail.clone(),
            page: model.page(),
            removable: place.is_some() || partial > 0,
            path: place.map(|dir| dir.join(model.file_name(0)).to_string_lossy().into_owned()),
            partial,
            fit: self.shown_fit(model.size(), model.sparse),
            builtin: model.id == DEFAULT_MODEL,
            fetching: lock(&FETCHES).contains_key(&model.id),
        }
    }
}

fn hub_file() -> Result<PathBuf, String> {
    Ok(local_dir()?.join("popular.json"))
}

/// 명령의 출력. 드라이버가 멈춰 끝나지 않으면 20초 뒤 그만둔다.
fn listed(command: &mut Command) -> Option<String> {
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let _job = job::Job::holding(&child); // 놓으면 함께 끝난다.
    let mut pipe = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = pipe.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    });
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(20) {
        if !matches!(child.try_wait(), Ok(None)) {
            return reader.join().ok();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

/// 그래픽 장치 목록. 엔진을 한 번 띄워 물어보므로(0.5초쯤) 잠시 기억해 둔다.
fn devices(fresh: bool) -> Vec<Device> {
    static KNOWN: Mutex<Option<(Instant, Vec<Device>)>> = Mutex::new(None);
    let mut known = lock(&KNOWN);
    if let Some((at, list)) = known.as_ref() {
        if !fresh && at.elapsed() < Duration::from_secs(60) {
            return list.clone();
        }
    }
    let Some(dir) = engine_dir() else { return Vec::new() };
    let list = listed(engine_command(&dir).arg("--list-devices")).map(|out| core::devices(&out)).unwrap_or_default();
    *known = Some((Instant::now(), list.clone()));
    list
}

/// 엔진을 부르는 명령. 사용자의 환경 변수(`LLAMA_ARG_…`)가 설정을 바꾸지 못하게 모두 뺀다.
fn engine_command(dir: &Path) -> Command {
    let mut command = Command::new(dir.join(PROGRAM));
    command.current_dir(dir).stdin(Stdio::null()).creation_flags(CREATE_NO_WINDOW);
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_uppercase();
        if ["LLAMA_", "GGML_", "HF_", "HUGGING", "ANTHROPIC_", "CLAUDE", "CYPHER_"].iter().any(|head| upper.starts_with(head)) {
            command.env_remove(name);
        }
    }
    command
}

#[tauri::command]
pub async fn llm_state(fresh: Option<bool>) -> Result<LlmState, String> {
    blocking(move || {
        let folder = model_folder()?;
        let (machine, devices) = Machine::look(fresh == Some(true));
        let records = records();
        let (popular, hub_at, hub_old) = llm_hub::popular(&hub_file()?, &|size, sparse| machine.fit(size, sparse));
        offer(&popular);
        let selected = default_model();
        let view = |model: &Model| machine.view(model, &folder);
        let kept = |view: &ModelView| view.path.is_some() || view.partial > 0 || view.fetching;
        let fixed_of = |model: &Model| FIXED.iter().find(|fixed| llm_hub::key(&fixed.repo) == llm_hub::key(&model.repo));
        // 기본 모델, 골라 받은 모델, 인기순. 인기 목록에 추천 모델이 있으면 확인해 둔 추천 모델의 것을 보인다.
        let mut models: Vec<ModelView> = FIXED.iter().filter(|model| model.id == DEFAULT_MODEL).map(view).collect();
        models.extend(records.iter().map(view).filter(kept));
        for model in &popular {
            let shown = view(fixed_of(model).unwrap_or(model));
            // 같은 저장소의 다른 크기를 이미 받았으면 그것만 보인다.
            if !models.iter().any(|known| known.id == shown.id || known.page == shown.page) {
                models.push(shown);
            }
        }
        // 목록을 받지 못했으면 추천 모델을 모두, 받았으면 거기 없는 추천 모델은 받아 둔 것만 보인다.
        for model in FIXED.iter() {
            let shown = view(model);
            if !models.iter().any(|known| known.id == shown.id) && (popular.is_empty() || kept(&shown) || shown.id == selected) {
                models.push(shown);
            }
        }
        let known: Vec<PathBuf> = models.iter().filter_map(|model| model.path.as_ref().map(PathBuf::from)).collect();
        for (path, size) in own_models(&folder) {
            if known.iter().any(|known| crate::paths::same_place(known, &path)) {
                continue;
            }
            let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            models.push(ModelView {
                id: path.to_string_lossy().into_owned(),
                name: name.trim_end_matches(".gguf").to_string(),
                maker: String::new(),
                size,
                license: String::new(),
                note: "모델 폴더에 있는 파일".into(),
                detail: String::new(),
                page: String::new(),
                path: Some(path.to_string_lossy().into_owned()),
                partial: 0,
                fit: machine.shown_fit(size, false),
                builtin: false,
                removable: false,
                fetching: false,
            });
        }
        let now = settings();
        Ok(LlmState {
            engine: machine.known,
            engine_size: ENGINE_SIZE,
            engine_fetching: lock(&FETCHES).contains_key(ENGINE_ID),
            models,
            disk_free: free_space(&folder),
            folder: folder.to_string_lossy().into_owned(),
            custom_folder: !now.folder.is_empty(),
            devices,
            memory: machine.memory,
            selected,
            hub_at,
            hub_old,
            context: context_size(),
            contexts: CONTEXTS,
            loaded: loaded_model(),
        })
    })
    .await
}

/// 허깅페이스의 인기 목록을 새로 받는다. 화면을 열었을 때 오래됐거나, 사용자가 [새로 고침]을 눌렀을 때 부른다.
#[tauri::command]
pub async fn llm_hub_refresh() -> Result<(), String> {
    blocking(|| {
        let (machine, _) = Machine::look(false);
        llm_hub::refresh(&hub_file()?, machine.gpu + machine.memory)
    })
    .await
}

/// 허깅페이스에서 모델을 찾는다.
#[tauri::command]
pub async fn llm_hub_search(query: String) -> Result<Vec<ModelView>, String> {
    blocking(move || {
        let folder = model_folder()?;
        let (machine, _) = Machine::look(false);
        let found = llm_hub::search(&query, &|size, sparse| machine.fit(size, sparse))?;
        offer(&found);
        // 이미 고른 저장소면 받아 둔 크기로 보인다.
        let records = records();
        Ok(found.iter().map(|model| machine.view(records.iter().find(|known| known.repo == model.repo).unwrap_or(model), &folder)).collect())
    })
    .await
}

/// 모델 폴더를 바꾼다(`None`이면 앱의 폴더로). 있던 모델은 옮기지 않는다.
#[tauri::command]
pub async fn llm_folder(path: Option<String>) -> Result<(), String> {
    blocking(move || {
        let path = path.unwrap_or_default();
        if !path.is_empty() && !Path::new(&path).is_dir() {
            return Err(format!("폴더가 없습니다: {path}"));
        }
        save_settings(|settings| settings.folder = path)
    })
    .await
}

/// 새 대화에 쓸 모델과 컨텍스트 크기를 기억한다.
#[tauri::command]
pub async fn llm_choose(model: Option<String>, context: Option<u64>) -> Result<(), String> {
    blocking(move || {
        if let Some(model) = &model {
            locate(model)?;
        }
        if context.is_some_and(|size| !CONTEXTS.contains(&size)) {
            return Err("지원하지 않는 컨텍스트 크기입니다.".into());
        }
        save_settings(|settings| {
            if let Some(model) = model {
                settings.model = model;
            }
            if let Some(context) = context {
                settings.context = context;
            }
        })
    })
    .await
}

// ───────────────────────── 받기 ─────────────────────────

/// 엔진을 받을 때 쓰는 이름(모델의 id와 겹치지 않는다).
const ENGINE_ID: &str = "engine";
const CANCELLED: &str = "다운로드를 중지했습니다.";
/// 받는 중인 것과 그만두라는 표시.
static FETCHES: LazyLock<Mutex<HashMap<String, Arc<AtomicBool>>>> = LazyLock::new(Default::default);

/// 받는 동안 화면에 알리는 소식(`llm-fetch`).
#[derive(Clone, Serialize)]
struct FetchNews {
    id: String,
    done: u64,
    total: u64,
    /// "get", "check"(확인 중), "done", "stopped", "failed"
    state: &'static str,
    error: Option<String>,
}

fn part_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.part"))
}

/// 받다 만 크기(다 받은 조각 포함).
fn partial_size(model: &Model, dir: &Path) -> u64 {
    let dir = model.home(dir);
    let size = |path: PathBuf| fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    (0..model.files.len()).map(|index| size(dir.join(model.file_name(index))).max(size(part_path(&dir, model.file_name(index)))).min(model.files[index].size)).sum()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `url`의 파일을 `to`에 받는다. 받다 만 `….part`가 있으면 이어 받고, 다 받으면 크기와 sha256을 확인한 뒤 제 이름으로 바꾼다.
/// `say(받은 바이트, 확인 중인지)`로 진행을 알린다.
fn fetch_file(url: &str, to: &Path, size: u64, sha256: &str, cancel: &AtomicBool, say: &dyn Fn(u64, bool)) -> Result<(), String> {
    let stopped = || cancel.load(Ordering::SeqCst);
    let part = part_path(to.parent().ok_or("다운로드 폴더가 올바르지 않습니다.")?, &to.file_name().unwrap_or_default().to_string_lossy());
    let mut file = fs::File::options().read(true).write(true).create(true).truncate(false).open(&part).map_err(|e| format!("{}을(를) 만들지 못했습니다: {e}", part.display()))?;
    let mut have = file.metadata().map_err(err)?.len();
    if have > size {
        file.set_len(0).map_err(err)?;
        have = 0;
    }
    // 이어 받으려면 이미 받은 만큼의 해시부터 다시 낸다.
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut hashed = 0;
    while hashed < have {
        if stopped() {
            return Err(CANCELLED.into());
        }
        let read = file.read(&mut buf).map_err(err)?;
        if read == 0 {
            break;
        }
        hash.update(&buf[..read]);
        hashed += read as u64;
        say(hashed, true);
    }
    have = hashed;
    file.seek(SeekFrom::Start(have)).map_err(err)?;
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(15)).timeout_read(Duration::from_secs(60)).redirects(5).build();
    let mut failures = 0;
    while have < size {
        if stopped() {
            return Err(CANCELLED.into());
        }
        let before = have;
        let mut request = agent.get(url).set("User-Agent", "Cypher").set("Accept-Encoding", "identity");
        if have > 0 {
            request = request.set("Range", &format!("bytes={have}-"));
        }
        let problem = match request.call() {
            Ok(response) => {
                if have > 0 {
                    let from_here = response.status() == 206 && response.header("Content-Range").is_some_and(|range| range.starts_with(&format!("bytes {have}-")));
                    if !from_here {
                        // 이어 받기를 받지 않는 서버: 처음부터 다시 받는다.
                        file.set_len(0).map_err(err)?;
                        file.seek(SeekFrom::Start(0)).map_err(err)?;
                        hash = Sha256::new();
                        have = 0;
                    }
                }
                let mut body = response.into_reader();
                loop {
                    if stopped() {
                        return Err(CANCELLED.into());
                    }
                    match body.read(&mut buf) {
                        Ok(0) => break "서버가 연결을 끊었습니다".to_string(),
                        Ok(read) => {
                            if have + read as u64 > size {
                                drop(file);
                                let _ = fs::remove_file(&part);
                                return Err("다운로드한 파일의 크기가 다릅니다.".into());
                            }
                            file.write_all(&buf[..read]).map_err(|e| format!("파일에 쓰지 못했습니다: {e}"))?;
                            hash.update(&buf[..read]);
                            have += read as u64;
                            say(have, false);
                        }
                        Err(e) => break e.to_string(),
                    }
                }
            }
            Err(ureq::Error::Status(code, _)) if code < 500 && code != 408 && code != 429 => return Err(format!("서버에서 파일을 다운로드하지 못했습니다(HTTP {code}).")),
            Err(e) => e.to_string(),
        };
        if have >= size {
            break;
        }
        // 조금이라도 받았으면 끊긴 횟수를 새로 센다.
        failures = if have > before { 1 } else { failures + 1 };
        if failures > 5 {
            return Err(format!("연결이 반복해서 끊깁니다({problem}). 다시 누르면 이어서 다운로드합니다."));
        }
        for _ in 0..failures * 10 {
            if stopped() {
                return Err(CANCELLED.into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    file.sync_all().map_err(err)?;
    drop(file);
    if hex(&hash.finalize()) != sha256 {
        let _ = fs::remove_file(&part);
        return Err("다운로드한 파일의 SHA-256이 일치하지 않아 삭제했습니다. 다시 다운로드해 주세요.".into());
    }
    fs::rename(&part, to).map_err(|e| format!("{}을(를) 저장하지 못했습니다: {e}", to.display()))
}

fn fetch_model(model: &Model, cancel: &AtomicBool, say: &dyn Fn(u64, bool)) -> Result<(), String> {
    if catalog_place(model).is_some() {
        return Ok(());
    }
    let folder = model_folder()?;
    let dir = model.home(&folder);
    fs::create_dir_all(&dir).map_err(|e| format!("{}을(를) 만들지 못했습니다: {e}", dir.display()))?;
    let left = model.size().saturating_sub(partial_size(model, &folder));
    // 디스크를 가득 채우지 않는다(1GB는 남긴다).
    if let Some(free) = free_space(&dir).filter(|free| *free < left + (1 << 30)) {
        return Err(format!("디스크 공간이 부족합니다. {:.1}GB가 필요한데 {:.1}GB가 남았습니다. 공간을 비우거나 모델 폴더를 바꿔 주세요.", (left + (1 << 30)) as f64 / 1e9, free as f64 / 1e9));
    }
    let mut before = 0;
    for (index, file) in model.files.iter().enumerate() {
        let to = dir.join(model.file_name(index));
        if fs::metadata(&to).is_ok_and(|meta| meta.len() == file.size) {
            before += file.size;
            continue;
        }
        let url = format!("https://huggingface.co/{}/resolve/{}/{}", model.repo, model.revision, file.path);
        fetch_file(&url, &to, file.size, &file.sha256, cancel, &|done, checking| say(before + done, checking))?;
        before += file.size;
    }
    Ok(())
}

/// 잠글 수 있으면 잠근다. 쥐고 있던 스레드가 죽어 남은 잠금은 이어 쓴다.
fn try_hold<T>(mutex: &Mutex<T>) -> Option<std::sync::MutexGuard<'_, T>> {
    match mutex.try_lock() {
        Ok(guard) => Some(guard),
        Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

fn fetch_engine(cancel: &AtomicBool, say: &dyn Fn(u64, bool)) -> Result<(), String> {
    // 모델 둘을 함께 받으면 둘 다 엔진을 받으려 한다. 하나가 받는 동안 다른 하나는 기다렸다가 그것을 쓴다.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = loop {
        if let Some(one) = try_hold(&ONE) {
            break one;
        }
        if cancel.load(Ordering::SeqCst) {
            return Err(CANCELLED.into());
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    if engine_dir().is_some() {
        return Ok(());
    }
    let base = local_dir()?.join("engine");
    let work = base.join(format!("work-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(err)?;
    let outcome = (|| {
        let zip = work.join("engine.zip");
        fetch_file(ENGINE_URL, &zip, ENGINE_SIZE, ENGINE_SHA256, cancel, say)?;
        let fresh = work.join("engine");
        unzip(&fs::read(&zip).map_err(err)?, &fresh, MAX_ENGINE)?;
        if !is_engine(&fresh) {
            return Err("다운로드한 엔진에 필요한 파일이 없습니다.".to_string());
        }
        let home = base.join(ENGINE_VERSION);
        let _ = fs::remove_dir_all(&home);
        fs::rename(&fresh, &home).map_err(|e| format!("엔진을 설치 폴더로 옮기지 못했습니다: {e}"))
    })();
    let _ = fs::remove_dir_all(&work);
    outcome
}

/// 모델(또는 `engine`)을 받는다. 엔진이 없으면 모델을 받을 때 함께 받는다. 진행은 `llm-fetch`로 알리고, 다 받으면 돌아온다.
#[tauri::command]
pub async fn llm_fetch(app: tauri::AppHandle, id: String) -> Result<(), String> {
    let model = catalog(&id).or_else(|| lock(&OFFERS).get(&id).cloned());
    if model.is_none() && id != ENGINE_ID {
        return Err("목록에 없는 모델입니다.".into());
    }
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut fetches = lock(&FETCHES);
        if fetches.contains_key(&id) {
            return Err("이미 다운로드하는 중입니다.".into());
        }
        fetches.insert(id.clone(), cancel.clone());
    }
    blocking(move || {
        use tauri::Emitter;
        // 어떻게 끝나든(패닉 포함) 받는 중 표시를 지운다.
        struct Done(String);
        impl Drop for Done {
            fn drop(&mut self) {
                lock(&FETCHES).remove(&self.0);
            }
        }
        let done = Done(id.clone());
        let engine = if engine_dir().is_some() { 0 } else { ENGINE_SIZE };
        let total = engine + model.as_ref().map_or(0, Model::size);
        let tell = |done: u64, state: &'static str, error: Option<String>| {
            let _ = app.emit_to("main", "llm-fetch", FetchNews { id: id.clone(), done, total, state, error });
        };
        let last = std::cell::Cell::new(None::<Instant>);
        let say = |before: u64, done: u64, checking: bool| {
            if last.get().is_none_or(|at| at.elapsed() > Duration::from_millis(300)) {
                last.set(Some(Instant::now()));
                tell(before + done, if checking { "check" } else { "get" }, None);
            }
        };
        let outcome = fetch_engine(&cancel, &|done, checking| say(0, done, checking)).and_then(|()| {
            let Some(model) = &model else { return Ok(()) };
            // 다음에 켜도 이어 받고 이름을 알 수 있게 적어 둔다.
            if !model.folder.is_empty() {
                change_records(|records| {
                    records.retain(|known| known.id != model.id);
                    records.push(model.clone());
                })?;
            }
            fetch_model(model, &cancel, &|done, checking| say(engine, done, checking))
        });
        drop(done);
        match &outcome {
            Ok(()) => tell(total, "done", None),
            Err(text) if text == CANCELLED => tell(0, "stopped", None),
            Err(text) => tell(0, "failed", Some(text.clone())),
        }
        outcome
    })
    .await
}

/// 받기를 멈춘다. 받은 만큼은 남겨 두어 다음에 이어 받는다.
#[tauri::command]
pub fn llm_fetch_stop(id: String) {
    if let Some(cancel) = lock(&FETCHES).get(&id) {
        cancel.store(true, Ordering::SeqCst);
    }
}

/// 앱이 받은 모델을 지운다(받다 만 것 포함). 배포 묶음에 든 것과 사용자의 파일은 지우지 않는다.
#[tauri::command]
pub async fn llm_model_remove(id: String) -> Result<(), String> {
    blocking(move || {
        let model = catalog(&id).ok_or("앱에서 다운로드한 모델만 삭제할 수 있습니다.")?;
        if lock(&FETCHES).contains_key(&id) {
            return Err("다운로드하는 중입니다. 먼저 다운로드를 중지해 주세요.".into());
        }
        if lock(&SERVER).as_ref().is_some_and(|server| server.model == id) {
            unload()?;
        }
        for dir in [model_folder()?, local_dir()?.join("models")].map(|dir| model.home(&dir)) {
            for index in 0..model.files.len() {
                for path in [dir.join(model.file_name(index)), part_path(&dir, model.file_name(index))] {
                    if path.is_file() {
                        fs::remove_file(&path).map_err(|e| format!("{}을(를) 삭제하지 못했습니다: {e}", path.display()))?;
                    }
                }
            }
            if !model.folder.is_empty() {
                let _ = fs::remove_dir(&dir); // 비었을 때만 지워진다.
            }
        }
        if model.folder.is_empty() { Ok(()) } else { change_records(|records| records.retain(|known| known.id != id)) }
    })
    .await
}

// ───────────────────────── 모델 서버 ─────────────────────────

/// 모델은 답하는 동안에만 메모리에 둔다(사용자가 정한 기본값). 사용자가 [모델 유지]를 켜면 답한 뒤에도 남겨 두되, 이만큼 쓰지 않으면 내린다.
const KEEP_LIMIT: Duration = Duration::from_secs(10 * 60);
/// 유지를 껐을 때: 요청이 끝나면 이만큼 뒤에 내린다(기다리던 글이 바로 이어지면 다시 올리지 않게 아주 잠깐만 둔다).
const DONE_LIMIT: Duration = Duration::from_secs(1);
/// 유지를 껐을 때: 요청을 처리하는 중이지만 명령이 돌거나 사용자의 허용을 기다리느라 모델이 쉬면 이만큼 뒤에 내린다.
const PAUSE_LIMIT: Duration = Duration::from_secs(60);
/// 다른 프로그램 몫으로 남겨 둘 메모리. 모델을 올리면 이보다 적게 남을 것 같으면 올리지 않고, 쉬는 모델은 이보다 적게 남으면 내린다.
/// 메모리가 바닥나면 이 앱만이 아니라 Windows의 화면 합성(dwm.exe)과 다른 프로그램까지 죽는다.
const SPARE: u64 = 2 << 30;
/// 이보다 적게 남으면 답하는 중이라도 모델을 내린다.
const DANGER: u64 = 700 << 20;
/// 모델을 올리는 데 기다리는 시간의 한도(느린 디스크의 큰 모델).
const START_LIMIT: Duration = Duration::from_secs(15 * 60);
const BELOW_NORMAL_PRIORITY: u32 = 0x4000;

pub struct Server {
    pub model: String,
    wanted_context: u64,
    pub context: u64,
    /// 이 모델이 도구를 쓸 수 있는지.
    pub tools: bool,
    port: u16,
    key: String,
    child: Mutex<Child>,
    job: Option<job::Job>,
    /// 요청을 보내는 중인 대화의 수.
    busy: AtomicUsize,
    last: Mutex<Instant>,
    /// 메모리가 모자라 내렸는지. 끊긴 요청의 오류 글이 달라진다.
    starved: AtomicBool,
}

/// 앞으로 더 잡을 수 있는 메모리(커밋 여유: 실제 메모리와 페이지 파일을 더한 것에서 남은 몫). 그래픽 메모리에 올리는 몫도 여기서 나간다.
fn spare_memory() -> u64 {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut now = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: 크기를 적은 구조체를 넘긴다.
    if unsafe { GlobalMemoryStatusEx(&mut now) }.is_err() { u64::MAX } else { now.ullAvailPageFile }
}

/// 모델을 올리는 데 드는 메모리의 어림값: 그래픽 메모리(`gpu`)에 올리는 몫, CPU로 처리할 몫, 컨텍스트, 계산에 쓰는 몫.
/// CPU로 처리할 몫은 파일을 그대로 비춰 쓰는 것이 많아 반만 센다(나머지는 올리는 동안 지켜본다).
fn need_memory(size: u64, gpu: u64, context: u64) -> u64 {
    let on_gpu = size.min(gpu);
    on_gpu + on_gpu / 10 + (size - on_gpu) / 2 + context * ((48 << 10) + size / 200_000) + (3 << 29)
}

/// 모델을 올려도 다른 프로그램이 쓸 메모리가 남는지.
fn room_for(need: u64, spare: u64) -> Result<(), String> {
    if spare >= need.saturating_add(SPARE) {
        return Ok(());
    }
    let gb = |bytes: u64| format!("{:.1}GB", bytes as f64 / (1u64 << 30) as f64);
    Err(format!(
        "메모리가 부족해 모델을 불러오지 않았습니다(필요 {}, 남음 {}). 메모리를 많이 쓰는 프로그램을 닫거나, 컨텍스트를 줄이거나, 더 작은 모델을 선택해 주세요.",
        gb(need.saturating_add(SPARE)),
        gb(spare)
    ))
}

const STARVED: &str = "PC의 메모리가 부족해 모델을 메모리에서 해제했습니다. 메모리를 많이 쓰는 프로그램을 닫고 다시 요청해 주세요.";

/// 답한 뒤에도 모델을 메모리에 남겨 둘지. 저장하지 않는다: 앱을 켤 때마다 꺼진 채로 시작한다.
static KEEP: AtomicBool = AtomicBool::new(false);
/// 요청을 처리하는 중인 대화의 수.
static WORKING: AtomicUsize = AtomicUsize::new(0);

/// 요청 하나를 처리하는 동안 쥐는 표.
pub struct Working(());

impl Working {
    pub fn new() -> Working {
        WORKING.fetch_add(1, Ordering::SeqCst);
        Working(())
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        WORKING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 쉬는 모델을 얼마나 뒤에 내릴지. `keep`: 사용자가 유지를 켰는지, `working`: 요청을 처리하는 중인지, `tight`: PC의 메모리가 모자라는지.
fn rest_limit(keep: bool, working: bool, tight: bool) -> Duration {
    match (keep, working) {
        _ if tight => DONE_LIMIT,
        (true, _) => KEEP_LIMIT,
        (false, true) => PAUSE_LIMIT,
        (false, false) => DONE_LIMIT,
    }
}

static SERVER: LazyLock<Mutex<Option<Arc<Server>>>> = LazyLock::new(Default::default);
/// 서버를 띄우거나 내리는 동안 쥔다.
static CHANGING: Mutex<()> = Mutex::new(());
/// 지금 불러오는 중인 모델.
static LOADING: Mutex<Option<String>> = Mutex::new(None);

/// 모델이 메모리에 있는지(화면 위쪽의 표시). `state`: `off`(없음), `loading`(불러오는 중), `on`(있음).
#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct Memory {
    state: &'static str,
    model: String,
    name: String,
}

fn memory_of(loading: Option<String>, loaded: Option<String>) -> Memory {
    let state = if loading.is_some() { "loading" } else if loaded.is_some() { "on" } else { "off" };
    let model = loading.or(loaded).unwrap_or_default();
    Memory { state, name: if model.is_empty() { String::new() } else { model_name(&model) }, model }
}

fn memory_now() -> Memory {
    let loading = lock(&LOADING).clone();
    memory_of(loading, loaded_model())
}

/// 지금 메모리에 있는 모델.
fn loaded_model() -> Option<String> {
    lock(&SERVER).as_ref().filter(|server| server.alive()).map(|server| server.model.clone())
}

/// 상태를 알릴 화면. 화면이 처음 물어볼 때 적는다.
static SCREEN: OnceLock<tauri::AppHandle> = OnceLock::new();

/// 모델이 올라오거나 내려갔을 수 있을 때 부른다. 달라졌으면 `llm-memory`로 알린다. SERVER를 쥔 채로 부르지 않는다.
fn tell_memory() {
    use tauri::Emitter;
    static TOLD: Mutex<Option<Memory>> = Mutex::new(None);
    let Some(app) = SCREEN.get() else { return };
    // 보고 알릴 때까지 쥔다: 두 스레드가 함께 알려도 나중에 본 상태가 나중에 간다.
    let mut told = lock(&TOLD);
    let now = memory_now();
    if told.as_ref() != Some(&now) {
        let _ = app.emit_to("main", "llm-memory", &now);
        *told = Some(now);
    }
}

/// 불러오는 동안 쥐는 표. 놓으면(실패해도) 그때의 상태를 알린다.
struct Loading;

impl Loading {
    fn new(model: &str) -> Loading {
        *lock(&LOADING) = Some(model.to_string());
        tell_memory();
        Loading
    }
}

impl Drop for Loading {
    fn drop(&mut self) {
        *lock(&LOADING) = None;
        tell_memory();
    }
}

#[tauri::command]
pub async fn llm_memory(app: tauri::AppHandle) -> Result<Memory, String> {
    let _ = SCREEN.set(app);
    blocking(|| Ok(memory_now())).await
}

/// 답을 받는 함수: (HTTP 상태 코드, 받은 만큼). 오류를 돌려주면 그만 받는다.
pub type Take<'a> = dyn FnMut(u16, &[u8]) -> Result<(), String> + 'a;

/// 요청 하나의 연결을 다루는 방법.
pub struct Wire<'a> {
    /// 연결을 잠시 넣어 두는 곳: 다른 스레드가 그것을 끊으면 바로 멈춘다(서버도 그때 쓰기를 멈춘다).
    pub hold: &'a Mutex<Option<TcpStream>>,
    pub stop: &'a AtomicBool,
    /// 답이 이만큼 오지 않으면 그만둔다.
    pub limit: Option<Duration>,
}

impl Server {
    fn alive(&self) -> bool {
        matches!(lock(&self.child).try_wait(), Ok(None))
    }

    fn kill(&self) {
        if let Some(job) = &self.job {
            job.kill();
        }
        let mut child = lock(&self.child);
        let _ = child.kill();
        let _ = child.wait();
    }

    /// 요청을 보내고 답의 본문을 받는 대로 `take(상태 코드, 받은 것)`에 넘긴다(오류를 돌려주면 그만 받는다). HTTP 상태 코드를 돌려준다.
    pub fn send(&self, method: &str, path: &str, body: &str, wire: &Wire, take: &mut Take) -> Result<u16, String> {
        struct Held<'a>(&'a Mutex<Option<TcpStream>>);
        impl Drop for Held<'_> {
            fn drop(&mut self) {
                lock(self.0).take();
            }
        }
        let lost = |e: std::io::Error| if self.starved.load(Ordering::SeqCst) { STARVED.into() } else { format!("모델 서버와 연결이 끊겼습니다: {e}") };
        let mut stream = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, self.port).into(), Duration::from_secs(5)).map_err(lost)?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(wire.limit);
        *lock(wire.hold) = stream.try_clone().ok();
        let _held = Held(wire.hold);
        // 연결을 넣기 직전에 멈췄으면 끊을 것이 없었다.
        if wire.stop.load(Ordering::SeqCst) {
            return Err(STOPPED.into());
        }
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.port,
            self.key,
            body.len()
        );
        stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body.as_bytes())).map_err(lost)?;
        let mut got = Vec::new();
        let mut buf = [0u8; 16 << 10];
        let end = loop {
            if let Some(at) = got.windows(4).position(|part| part == b"\r\n\r\n") {
                break at;
            }
            let read = stream.read(&mut buf).map_err(lost)?;
            if read == 0 || got.len() > 64 << 10 {
                return Err("모델 서버가 응답하지 않고 연결을 끊었습니다.".into());
            }
            got.extend_from_slice(&buf[..read]);
        };
        let head = String::from_utf8_lossy(&got[..end]).to_lowercase();
        let status: u16 = head.split_whitespace().nth(1).and_then(|code| code.parse().ok()).ok_or("모델 서버의 응답을 읽지 못했습니다.")?;
        let field = |name: &str| head.lines().find_map(|line| line.strip_prefix(name)).map(|value| value.trim().to_string());
        let mut chunked = field("transfer-encoding:").is_some_and(|value| value.contains("chunked")).then(core::Chunked::default);
        let mut left = if chunked.is_some() { None } else { field("content-length:").and_then(|value| value.parse::<usize>().ok()) };
        let mut feed = |bytes: &[u8]| -> Result<bool, String> {
            match (&mut chunked, &mut left) {
                (Some(chunked), _) => {
                    let mut out = Vec::new();
                    let done = chunked.push(bytes, &mut out)?;
                    take(status, &out)?;
                    Ok(done)
                }
                (None, Some(left)) => {
                    let part = &bytes[..bytes.len().min(*left)];
                    take(status, part)?;
                    *left -= part.len();
                    Ok(*left == 0)
                }
                (None, None) => {
                    take(status, bytes)?;
                    Ok(false)
                }
            }
        };
        let mut done = feed(&got[end + 4..])?;
        while !done {
            let read = stream.read(&mut buf).map_err(lost)?;
            if read == 0 {
                break;
            }
            done = feed(&buf[..read])?;
        }
        if self.starved.load(Ordering::SeqCst) {
            return Err(STARVED.into());
        }
        let _ = stream.shutdown(Shutdown::Both);
        Ok(status)
    }

    fn get(&self, path: &str) -> Result<(u16, Value), String> {
        let mut body = Vec::new();
        // 서버가 멈춰 답하지 않아도 부르는 쪽이 중지와 시간 한도를 볼 수 있게 짧게 기다린다.
        let wire = Wire { hold: &Mutex::new(None), stop: &AtomicBool::new(false), limit: Some(Duration::from_secs(5)) };
        let status = self.send("GET", path, "", &wire, &mut |_, bytes| {
            body.extend_from_slice(bytes);
            Ok(())
        })?;
        Ok((status, serde_json::from_slice(&body).unwrap_or(Value::Null)))
    }
}

/// 서버를 쓰는 동안 쥐는 표. 쥐고 있는 동안에는 쉰다고 내리지 않는다.
pub struct InUse(Arc<Server>);

impl InUse {
    fn new(server: Arc<Server>) -> InUse {
        server.busy.fetch_add(1, Ordering::SeqCst);
        InUse(server)
    }
}

impl std::ops::Deref for InUse {
    type Target = Server;
    fn deref(&self) -> &Server {
        &self.0
    }
}

impl Drop for InUse {
    fn drop(&mut self) {
        *lock(&self.0.last) = Instant::now();
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 그 모델의 서버를 쓴다. 떠 있지 않으면 띄우고 모델이 올라올 때까지 기다린다. 다른 모델이 떠 있으면 그것이 쉬고 있을 때 바꾼다.
pub fn use_server(model: &str, stop: &AtomicBool, say: &dyn Fn(&str)) -> Result<InUse, String> {
    let stopped = || stop.load(Ordering::SeqCst);
    let context = context_size();
    let mut told = false;
    loop {
        if stopped() {
            return Err(STOPPED.into());
        }
        // 다른 대화가 띄우는 중이면 기다린다(기다리는 동안에도 멈출 수 있게 조금씩).
        let Some(changing) = try_hold(&CHANGING) else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        let now = lock(&SERVER).clone().filter(|server| server.alive());
        if let Some(server) = now {
            if server.model == model && server.wanted_context == context {
                return Ok(InUse::new(server));
            }
            if server.busy.load(Ordering::SeqCst) > 0 {
                drop(changing);
                if !std::mem::replace(&mut told, true) {
                    say(&format!("다른 대화에서 {} 모델을 사용 중이라 기다리는 중", model_name(&server.model)));
                }
                std::thread::sleep(Duration::from_millis(300));
                continue;
            }
            server.kill();
        }
        *lock(&SERVER) = None;
        let loading = Loading::new(model);
        let server = Arc::new(start(model, context, stop, say)?);
        *lock(&SERVER) = Some(server.clone());
        drop(loading);
        watch_idle(server.clone());
        return Ok(InUse::new(server));
    }
}

/// 사용자가 멈췄다는 오류의 글(화면에는 "중지함"으로 보인다).
pub const STOPPED: &str = "중지했습니다.";

fn start(model: &str, context: u64, stop: &AtomicBool, say: &dyn Fn(&str)) -> Result<Server, String> {
    let dir = engine_dir().ok_or("모델을 실행할 엔진이 없습니다. 모델 목록에서 다운로드해 주세요.")?;
    let (file, name) = locate(model)?;
    let size = match catalog(model) {
        Some(known) => known.size(),
        None => own_models(&model_folder()?).into_iter().find(|(path, _)| *path == file).map(|(_, size)| size).unwrap_or(0),
    };
    let gpu = devices(false).iter().map(|device| device.total).max().unwrap_or(0);
    room_for(need_memory(size, gpu, context), spare_memory())?;
    say(&format!("{name} 모델을 불러오는 중"));
    // 빈 포트를 하나 얻는다. 그사이 다른 프로그램이 차지하면 서버가 뜨지 못하고 끝나므로 오류로 알게 된다.
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|listener| listener.local_addr()).map_err(err)?.port();
    let key = random_key()?;
    let mut child = engine_command(&dir)
        .arg("--model")
        .arg(&file)
        .args(["--host", "127.0.0.1", "--port", &port.to_string(), "--ctx-size", &context.to_string()])
        // 한 번에 하나만 답한다(나누면 컨텍스트도 나뉜다). 앞부분이 같은 대화는 기억해 둔 것을 다시 쓴다.
        .args(["--parallel", "1", "--cache-ram", "512", "--offline", "--no-ui", "--jinja"])
        // 작은 모델은 생각이 맴돌 때가 있다. 한도를 넘으면 엔진이 생각을 끝내고 답하게 한다.
        .args(["--reasoning-budget", MAX_THINK, "--reasoning-budget-message", "\n생각이 길어졌으니 여기까지 하고 답한다.\n"])
        .env("LLAMA_API_KEY", &key)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        // 모델이 CPU로 돌 때 다른 프로그램이 느려지지 않게 우선순위를 낮춘다.
        .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY)
        .spawn()
        .map_err(|e| format!("모델 서버를 시작하지 못했습니다: {e}"))?;
    let job = job::Job::holding(&child);
    let log: Arc<Mutex<std::collections::VecDeque<String>>> = Arc::default();
    if let Some(stderr) = child.stderr.take() {
        let log = log.clone();
        std::thread::spawn(move || {
            use std::io::BufRead;
            let mut lines = std::io::BufReader::new(stderr);
            let mut line = Vec::new();
            while lines.by_ref().take(16 << 10).read_until(b'\n', &mut line).is_ok_and(|read| read > 0) {
                let mut log = lock(&log);
                log.push_back(String::from_utf8_lossy(&line).trim_end().to_string());
                if log.len() > 60 {
                    log.pop_front();
                }
                line.clear();
            }
        });
    }
    let mut server = Server {
        model: model.to_string(),
        wanted_context: context,
        context,
        tools: false,
        port,
        key,
        child: Mutex::new(child),
        job,
        busy: AtomicUsize::new(0),
        last: Mutex::new(Instant::now()),
        starved: AtomicBool::new(false),
    };
    let began = Instant::now();
    loop {
        if stop.load(Ordering::SeqCst) {
            server.kill();
            return Err(STOPPED.into());
        }
        if !server.alive() {
            std::thread::sleep(Duration::from_millis(200)); // 남은 기록을 마저 읽는다.
            return Err(start_problem(&lock(&log).iter().cloned().collect::<Vec<_>>()));
        }
        if matches!(server.get("/health"), Ok((200, _))) {
            break;
        }
        if spare_memory() < DANGER {
            server.kill();
            return Err(STARVED.into());
        }
        if began.elapsed() > START_LIMIT {
            server.kill();
            return Err("모델을 불러오는 데 너무 오래 걸려 취소했습니다. 더 작은 모델을 선택해 주세요.".into());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    // 바쁜 PC에서는 첫 답이 늦을 수 있어 몇 번 물어본다.
    let props = (0..6).map(|_| server.get("/props")).find(|answer| answer.is_ok() || stop.load(Ordering::SeqCst) || !server.alive());
    match props.unwrap_or_else(|| Err("응답이 없습니다.".into())) {
        Ok((200, props)) => {
            server.context = props["default_generation_settings"]["n_ctx"].as_u64().filter(|n| *n > 0).unwrap_or(context);
            server.tools = props["chat_template_caps"]["supports_tools"].as_bool().unwrap_or(true);
        }
        other => {
            server.kill();
            return Err(format!("모델 서버의 상태를 읽지 못했습니다: {}", other.map(|(code, _)| format!("HTTP {code}")).unwrap_or_else(|e| e)));
        }
    }
    Ok(server)
}

/// 서버가 뜨지 못한 까닭을 기록에서 찾는다.
fn start_problem(log: &[String]) -> String {
    let all = log.join("\n").to_lowercase();
    if ["out of memory", "failed to allocate", "erroroutofdevicememory", "unable to allocate", "outofdevicememory"].iter().any(|word| all.contains(word)) {
        return "메모리가 부족해 모델을 불러오지 못했습니다. 컨텍스트를 줄이거나 더 작은 모델을 선택해 주세요.".into();
    }
    if all.contains("unknown model architecture") {
        return "이 엔진에서 지원하지 않는 모델입니다.".into();
    }
    let line = log.iter().rev().find(|line| line.to_lowercase().contains("error") || line.contains(" E ")).or(log.last());
    format!("모델을 불러오지 못했습니다. {}", line.map(|line| core::clip(line, 300)).unwrap_or_default())
}

/// 요청에 붙일 키(무작위 32바이트). 같은 PC의 다른 프로그램이 이 서버를 쓰지 못하게 한다.
fn random_key() -> Result<String, String> {
    use ring::rand::SecureRandom;
    let mut bytes = [0u8; 32];
    ring::rand::SystemRandom::new().fill(&mut bytes).map_err(|_| "키를 만들지 못했습니다.".to_string())?;
    Ok(hex(&bytes))
}

/// 쉬는 서버를 내린다(`rest_limit`).
fn watch_idle(server: Arc<Server>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        if !server.alive() {
            tell_memory(); // 스스로 죽었을 수 있다.
            return;
        }
        let spare = spare_memory();
        if spare < DANGER {
            server.starved.store(true, Ordering::SeqCst);
            server.kill(); // 다음 요청이 죽은 것을 알아채고 새로 올린다(자리가 있으면).
            tell_memory();
            return;
        }
        let Some(_changing) = try_hold(&CHANGING) else { continue };
        if server.busy.load(Ordering::SeqCst) == 0 && lock(&server.last).elapsed() >= rest_limit(KEEP.load(Ordering::SeqCst), WORKING.load(Ordering::SeqCst) > 0, spare < SPARE) {
            server.kill();
            let mut slot = lock(&SERVER);
            if slot.as_ref().is_some_and(|now| Arc::ptr_eq(now, &server)) {
                *slot = None;
            }
            drop(slot);
            tell_memory();
            return;
        }
    });
}

/// 모델을 메모리에서 내린다. 답하는 중이면 내리지 않는다.
pub fn unload() -> Result<(), String> {
    let _changing = try_hold(&CHANGING).ok_or("모델을 불러오는 중입니다. 잠시 뒤에 다시 시도해 주세요.")?;
    let mut slot = lock(&SERVER);
    if let Some(server) = slot.as_ref() {
        if server.busy.load(Ordering::SeqCst) > 0 && server.alive() {
            return Err("로컬 LLM이 답변하는 중입니다. 끝난 뒤에 다시 시도해 주세요.".into());
        }
        server.kill();
    }
    *slot = None;
    drop(slot);
    tell_memory();
    Ok(())
}

#[tauri::command]
pub async fn llm_unload() -> Result<(), String> {
    blocking(unload).await
}

/// [모델 유지]를 켜거나 끈다. 끄면 쉬는 모델은 바로 내려간다. `on`이 없으면 지금 값만 돌려준다.
#[tauri::command]
pub fn llm_keep(on: Option<bool>) -> bool {
    if let Some(on) = on {
        KEEP.store(on, Ordering::SeqCst);
    }
    KEEP.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    #[test]
    fn a_split_model_counts_every_piece() {
        let names = |path: &str| pieces(Path::new(path)).iter().map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(names("C:/m/Big-Q4-00001-of-00003.gguf"), ["Big-Q4-00001-of-00003.gguf", "Big-Q4-00002-of-00003.gguf", "Big-Q4-00003-of-00003.gguf"]);
        assert_eq!(names("C:/m/one-of-us.gguf"), ["one-of-us.gguf"]);
        assert_eq!(names("C:/m/가.gguf"), ["가.gguf"]);
    }

    #[test]
    fn 메모리의_모델_상태를_가린다() {
        let of = |loading: Option<&str>, loaded: Option<&str>| {
            let now = memory_of(loading.map(String::from), loaded.map(String::from));
            (now.state, now.model, now.name)
        };
        assert_eq!(of(None, None), ("off", String::new(), String::new()));
        assert_eq!(of(None, Some("D:/m/a.gguf")), ("on", "D:/m/a.gguf".into(), "a".into()));
        // 다른 모델로 바꾸는 중이면 새로 불러오는 것을 알린다.
        assert_eq!(of(Some("D:/m/b.gguf"), Some("D:/m/a.gguf")), ("loading", "D:/m/b.gguf".into(), "b".into()));
    }

    #[test]
    fn a_model_is_not_loaded_when_it_would_starve_other_programs() {
        // 기본 모델(1.95GB)을 32K로 올렸을 때 잰 값은 4.5GB였다: 어림값이 그보다 적으면 안 된다.
        let need = need_memory(1_949_047_968, 12 * GB, 32 << 10);
        assert!((9 * GB / 2..11 * GB / 2).contains(&need), "{need}");
        assert!(room_for(need, 8 * GB).is_ok());
        assert!(room_for(need, 5 * GB).unwrap_err().contains("메모리가 부족해"));
        // 그래픽 메모리보다 큰 모델도 전부를 센 것보다는 적게 잡는다(파일을 비춰 쓰는 몫).
        assert!(need_memory(28 * GB, 12 * GB, 16 << 10) < 28 * GB);
        assert!(room_for(u64::MAX, 100 * GB).is_err());
        assert!(spare_memory() > 0);
    }

    #[test]
    fn a_model_leaves_memory_right_after_the_answer_unless_kept() {
        assert!(!KEEP.load(Ordering::SeqCst), "기본은 남기지 않는 것이다");
        assert_eq!(rest_limit(false, false, false), DONE_LIMIT);
        assert_eq!(rest_limit(false, true, false), PAUSE_LIMIT);
        assert_eq!(rest_limit(true, false, false), KEEP_LIMIT);
        assert_eq!(rest_limit(true, true, true), DONE_LIMIT, "메모리가 모자라면 유지를 켰어도 내린다");
    }
}
