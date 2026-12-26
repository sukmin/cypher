//! 허깅페이스의 모델 목록: 요즘 인기 모델(스스로 갱신)과 검색. 받는 일은 `llm.rs`가 한다.
//!
//! - 모델 화면을 열었을 때 목록이 오래됐거나, 사용자가 [새로 고침]·[검색]을 누를 때만 접속한다. 보내는 것은 검색어뿐이다.
//! - 인기 목록은 원본 모델을 그대로 옮겨 올리는 곳(`TRUSTED`)의 것만 쓴다. 전체 인기순에는 누가 고쳤는지 모르는 변형이 많다.
//! - 지금 엔진이 열 수 있는 구조(`KNOWN`)의 대화 모델만 보이고, 여러 크기 가운데 이 PC에 맞는 것을 고른다.
//! - 파일의 크기와 sha256은 허깅페이스가 알려 준 판(커밋)의 값이다. 저장소와 파일 이름은 경로에 쓰므로 안전한 글자만 받는다.

use crate::llm::{Model, ModelFile, ENGINE_VERSION};
use crate::rust_ide::err;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const API: &str = "https://huggingface.co/api/models";
/// 인기 목록에 쓰는 곳. 앞에 있는 곳의 파일을 먼저 쓴다.
const TRUSTED: [&str; 3] = ["unsloth", "lmstudio-community", "ggml-org"];
/// 목록을 새로 받는 간격.
const STALE: u64 = 12 * 60 * 60;
/// 이보다 작은 모델은 코딩에 쓰기 어려워 인기 목록에서 뺀다.
const SMALLEST: u64 = 1_200_000_000;
const MAX_ANSWER: u64 = 24 << 20;
const POPULAR: usize = 15;

/// 엔진(`ENGINE_VERSION`)이 여는 대화 모델의 구조. llama.cpp의 `src/llama-arch.cpp`에서 뽑았다. 엔진을 올리면 함께 고친다.
const KNOWN: &str = "llama llama4 deci falcon grok gpt2 gptj gptneox mpt baichuan starcoder refact bloom stablelm qwen qwen2 qwen2moe qwen2vl sensenova_u1 qwen3 aion flint qwen3moe clover_moe qwen3next qwen3vl qwen3vlmoe qwen35 qwen35moe clef clef-omni clef2 vllm-decision2 qwen4exp phi2 phi3 phimoe plamo plamo2 plamo3 codeshell orion internlm2 minicpm minicpm3 gemma gemma2 gemma3 gemma3n gemma4 starcoder2 mamba mamba2 maple jamba falcon-h1 xverse command-r cohere2 cohere2moe dbrx olmo olmo2 olmoe muse-glimmer muse-spark openelm arctic deepseek deepseek2 deepseek32 deepseek4 deepseek41 xing4_0 chatglm glm4 glm4moe glm-dsa glm-loop bitnet jais jais2 nemotron nemotron_h nemotron_h_moe metis16 exaone exaone4 exaone-moe rwkv6 rwkv6qwen2 rwkv7 arwkv7 granite granitemoe granitehybrid graniteswitch granite_swa chameleon plm bailingmoe bailingmoe2 bailingmoe3 dots1 dots3note arcee afmoe minicpm5_moe laguna ernie4_5 ernie4_5-moe hunyuan-moe hunyuan-dense hunyuan_vl hy_v3 hy_v4 hy_v4_flash smollm3 gpt-oss lfm2 lfm2moe lfm3 quark zaya1 dream smallthinker llada llada-moe seed_oss grovemoe apertus minimax-01 hrm_text limite minimax-m2 minimax-m3 rnd1 mistral3 mistral4 mistral-large4 nemochonk mimo2 step35 spark2_5 maincoder maion-coder kimi-linear kimi-k3 kimi-k31 raon1 glm5-next talkie mellum nanbeige k2-horizon beam ergo bienenelfe1 kolibri1 ricursive inkling2 inkling2_loop domynedge";

/// 크기(양자화) 하나.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    label: String,
    bits: u8,
    files: Vec<ModelFile>,
}

impl Choice {
    fn size(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HubModel {
    repo: String,
    revision: String,
    name: String,
    maker: String,
    license: String,
    /// 최근 30일의 다운로드 수.
    downloads: u64,
    /// 올린 날(`2026-12-18`).
    created: String,
    sparse: bool,
    tools: bool,
    score: f64,
    /// 매개변수의 수(모르면 0).
    params: u64,
    choices: Vec<Choice>,
}

/// 저장해 둔 인기 목록.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// 받은 때(유닉스 시각, 초).
    at: u64,
    engine: String,
    models: Vec<HubModel>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|time| time.as_secs()).unwrap_or(0)
}

// ───────────────────────── 답 읽기 ─────────────────────────

/// 폴더와 파일 이름으로 써도 되는 글인지: 영문자·숫자로 시작하고 `._-`만 섞인 것.
fn plain(part: &str) -> bool {
    part.len() <= 150 && part.starts_with(|c: char| c.is_ascii_alphanumeric()) && !part.ends_with('.') && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_repo(repo: &str) -> bool {
    repo.split_once('/').is_some_and(|(owner, name)| plain(owner) && plain(name))
}

/// Windows가 장치로 여기는 이름(`con.gguf`)이 아닌지까지 본다.
fn is_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or_default().to_ascii_lowercase();
    let head = name.split('.').next().unwrap_or_default();
    let device = matches!(head, "con" | "prn" | "aux" | "nul") || (head.len() == 4 && (head.starts_with("com") || head.starts_with("lpt")));
    !device && name.ends_with(".gguf") && path.split('/').all(plain)
}

/// 받은 기록이나 저장한 목록을 다시 읽을 때 본다: 파일을 손으로 고쳤어도 폴더 밖을 가리키지 못한다.
pub fn is_safe(model: &Model) -> bool {
    is_repo(&model.repo)
        && model.folder == folder(&model.repo)
        && is_hex(&model.revision, 40)
        && !model.files.is_empty()
        && model.files.iter().all(|file| is_file(&file.path) && file.size > 0 && is_hex(&file.sha256, 64))
}

/// 모델 폴더 안에서 이 저장소의 파일을 두는 폴더. 저장소가 다르면 파일 이름이 같을 수 있어 따로 둔다.
fn folder(repo: &str) -> String {
    format!("hf--{}", repo.replace('/', "--"))
}

/// 같은 모델인지 견주는 이름: `unsloth/Qwen3.5-9B-GGUF`와 `ggml-org/Qwen3.5-9B-GGUF`는 같다.
pub fn key(repo: &str) -> String {
    let mut name = repo.rsplit('/').next().unwrap_or(repo).to_lowercase();
    for tail in ["-gguf", "-q4_0", "-qat"] {
        name.truncate(name.trim_end_matches(tail).len());
    }
    name
}

/// 보일 이름: `gemma-4-E2B-it-GGUF` → `Gemma 4 E2B`, `gemma-4-12b-it-qat-q4_0-gguf` → `Gemma 4 12B QAT`.
pub fn title(repo: &str) -> String {
    let name = repo.rsplit('/').next().unwrap_or(repo);
    let cut = |name: &str, tail: &str| name.len().checked_sub(tail.len()).filter(|at| name.is_char_boundary(*at) && name[*at..].eq_ignore_ascii_case(tail)).map(|at| name[..at].to_string());
    let mut name = name.to_string();
    let mut tuned = false;
    for tail in ["-GGUF", "-q4_0", "-qat", "-it", "-instruct"] {
        if let Some(short) = cut(&name, tail) {
            tuned |= tail == "-qat";
            name = short;
        }
    }
    let mut words: Vec<String> = name.split(['-', '_']).filter(|word| !word.is_empty()).map(String::from).collect();
    for word in &mut words {
        // 크기는 대문자로: `8b` → `8B`
        let number = word.strip_suffix(['b', 'B']).map(|head| head.trim_start_matches(['a', 'A', 'e', 'E']));
        if number.is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit() || b == b'.')) {
            *word = word.to_uppercase();
        }
    }
    if let Some(first) = words.first_mut().filter(|first| *first != "gpt") {
        first[..1].make_ascii_uppercase();
    }
    let name = words.join(" ").replacen("gpt oss", "gpt-oss", 1);
    if tuned { name + " QAT" } else { name }
}

fn maker(owner: &str) -> &str {
    match owner {
        "Qwen" => "Alibaba",
        "google" => "Google",
        "openai" => "OpenAI",
        "meta-models" | "meta-llama" => "Meta",
        "mistralai" => "Mistral AI",
        "deepseek-ai" => "DeepSeek",
        "thinkingmachines" => "Thinking Machines",
        "nvidia" => "NVIDIA",
        "microsoft" => "Microsoft",
        "ibm-granite" => "IBM",
        "HuggingFaceTB" => "Hugging Face",
        "zai-org" => "Z.ai",
        "MiniMaxAI" => "MiniMax",
        "LiquidAI" => "Liquid AI",
        "moonshotai" => "Moonshot AI",
        "LGAI-EXAONE" => "LG AI연구원",
        "naver-hyperclovax" => "네이버",
        "upstage" => "업스테이지",
        "kakaocorp" => "카카오",
        "skt" => "SK텔레콤",
        other => other,
    }
}

fn license(name: &str) -> String {
    match name {
        "" => String::new(),
        "apache-2.0" => "Apache 2.0".into(),
        "mit" => "MIT".into(),
        "other" => "별도 라이선스".into(),
        "gemma" => "Gemma 라이선스".into(),
        name if name.starts_with("llama") => format!("{} 라이선스", name.replacen("llama", "Llama ", 1)),
        name => name.chars().filter(|c| !c.is_control()).take(40).collect(),
    }
}

/// 전문가 혼합(MoE) 모델인지: 이름의 `A3B`(한 번에 쓰는 매개변수)나 구조의 이름으로 안다.
fn is_sparse(repo: &str, arch: &str) -> bool {
    let name = repo.to_ascii_lowercase();
    let bytes = name.as_bytes();
    let marked = (1..bytes.len()).any(|at| {
        let digits = bytes[at + 1..].iter().take_while(|b| b.is_ascii_digit() || **b == b'.').count();
        bytes[at] == b'a' && b"-_b".contains(&bytes[at - 1]) && digits > 0 && bytes.get(at + 1 + digits) == Some(&b'b')
    });
    marked || arch.contains("moe") || arch == "gpt-oss"
}

/// 목록의 항목 하나. 열 수 없거나 대화용이 아니면 `None`.
fn entry(value: &Value) -> Option<HubModel> {
    let repo = value["id"].as_str().filter(|repo| is_repo(repo))?;
    let revision = value["sha"].as_str().filter(|sha| is_hex(sha, 40))?;
    // 로그인해 동의해야 받을 수 있는 것은 뺀다.
    if value["gated"].as_bool() != Some(false) {
        return None;
    }
    if value["pipeline_tag"].as_str().is_some_and(|tag| !["text-generation", "image-text-to-text", "any-to-any"].contains(&tag)) {
        return None;
    }
    let lower = repo.to_lowercase();
    if ["embedding", "rerank", "-ocr", "-tts", "-asr", "-guard", "-assistant", "dflash"].iter().any(|word| lower.contains(word)) {
        return None;
    }
    let arch = value["gguf"]["architecture"].as_str().filter(|arch| KNOWN.split(' ').any(|known| known == *arch))?;
    let template = value["gguf"]["chat_template"].as_str()?;
    let owner = repo.split('/').next().unwrap_or_default();
    let base = &value["cardData"]["base_model"];
    // 원본을 만든 곳은 믿을 만한 곳이 적은 것만 쓴다. 누구나 "Qwen을 바탕으로 함"이라 적을 수 있다.
    let made = base.as_str().or_else(|| base[0].as_str()).and_then(|base| base.split_once('/')).map(|(owner, _)| owner).filter(|made| TRUSTED.contains(&owner) && plain(made));
    Some(HubModel {
        repo: repo.into(),
        revision: revision.into(),
        name: title(repo),
        maker: maker(made.unwrap_or(owner)).into(),
        license: license(value["cardData"]["license"].as_str().unwrap_or_default()),
        downloads: value["downloads"].as_u64().unwrap_or(0),
        created: value["createdAt"].as_str().and_then(|at| at.get(..10)).filter(|day| day.bytes().all(|b| b.is_ascii_digit() || b == b'-')).unwrap_or_default().into(),
        sparse: is_sparse(repo, arch),
        tools: template.contains("tools"),
        score: value["trendingScore"].as_f64().unwrap_or(0.0),
        params: value["gguf"]["total"].as_u64().unwrap_or(0),
        choices: Vec::new(),
    })
}

/// 파일 이름의 양자화 표시와 비트 수: `…-UD-Q4_K_XL` → (`UD-Q4_K_XL`, 4).
fn quant(stem: &str) -> Option<(String, u8)> {
    let upper = stem.to_ascii_uppercase();
    let bytes = upper.as_bytes();
    let starts = |at: usize| at == 0 || !bytes[at - 1].is_ascii_alphanumeric();
    if let Some(at) = upper.rfind("MXFP4").filter(|at| starts(*at)) {
        return Some((upper[at..at + 5].into(), 4));
    }
    let at = (0..bytes.len()).rev().find(|&at| {
        let digit = if bytes[at] == b'Q' { at + 1 } else if bytes[at..].starts_with(b"IQ") { at + 2 } else { return false };
        starts(at) && bytes.get(digit).is_some_and(u8::is_ascii_digit)
    })?;
    let label: String = upper[at..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    let bits = label.trim_start_matches(['I', 'Q']).bytes().next()? - b'0';
    let at = if upper[..at].ends_with("UD-") { at - 3 } else { at };
    Some((format!("{}{label}", if upper[at..].starts_with("UD-") { "UD-" } else { "" }), bits))
}

/// 저장소의 파일 목록에서 고를 수 있는 크기들을 뽑는다. 나뉜 모델은 조각이 모두 있어야 한다.
/// 매개변수의 수(`params`)에 비해 너무 작은 것은 본체가 아니라 함께 둔 다른 파일이다.
fn choices(tree: &Value, params: u64) -> Vec<Choice> {
    let mut groups: Vec<(String, usize, Vec<ModelFile>)> = Vec::new();
    for item in tree.as_array().into_iter().flatten() {
        let (Some(path), Some(sha256)) = (item["path"].as_str().filter(|path| is_file(path)), item["lfs"]["oid"].as_str().filter(|sha| is_hex(sha, 64))) else { continue };
        let lower = path.to_lowercase();
        // 그림 읽기용 덧붙임 파일과, 빠르게 답하도록 돕는 작은 모델은 혼자 열 수 없다.
        if lower.split('/').any(|part| ["mtp", "dflash", "draft", "eagle"].iter().any(|head| part.starts_with(head))) || ["mmproj", "imatrix", "-assistant", "-draft", "-mtp", "dflash"].iter().any(|word| lower.contains(word)) {
            continue;
        }
        let size = item["lfs"]["size"].as_u64().or_else(|| item["size"].as_u64()).unwrap_or(0);
        if size == 0 {
            continue;
        }
        let stem = &path[..path.len() - 5];
        let split = stem.rsplit_once("-of-").and_then(|(head, count)| {
            let (head, part) = head.rsplit_once('-')?;
            (part.len() == 5 && count.len() == 5).then_some(())?;
            Some((head, part.parse::<usize>().ok()?, count.parse::<usize>().ok()?))
        });
        let (head, total) = split.map_or((stem, 1), |(head, _, total)| (head, total));
        let file = ModelFile { path: path.into(), size, sha256: sha256.into() };
        match groups.iter_mut().find(|group| group.0 == head && group.1 == total) {
            Some(group) => group.2.push(file),
            None => groups.push((head.into(), total, vec![file])),
        }
    }
    let mut found: Vec<Choice> = groups
        .into_iter()
        .filter(|(_, total, files)| files.len() == *total)
        .filter_map(|(head, _, mut files)| {
            files.sort_by(|a, b| a.path.cmp(&b.path));
            let (label, bits) = quant(head.rsplit('/').next().unwrap_or(&head))?;
            (2..=8).contains(&bits).then_some(Choice { label, bits, files })
        })
        .filter(|choice| choice.size() >= params / 8)
        .collect();
    found.sort_by_key(Choice::size);
    found
}

/// 이 PC에 맞는 크기를 고른다: 그래픽 메모리에 다 들어가는 4비트, 안 되면 3비트…, 그래도 없으면 CPU와 나누어 돌릴 수 있는 것.
/// 2비트는 답이 크게 나빠져 다른 것이 하나도 들어가지 않을 때만 쓴다.
fn choose<'a>(choices: &'a [Choice], fit: &dyn Fn(u64) -> &'static str) -> Option<&'a Choice> {
    const ORDER: [u8; 6] = [4, 3, 5, 6, 7, 8];
    let of = |bits: u8| choices.iter().filter(move |choice| choice.bits == bits);
    ORDER
        .iter()
        .find_map(|bits| of(*bits).filter(|choice| fit(choice.size()) == "gpu").max_by_key(|choice| choice.size()))
        .or_else(|| ORDER.iter().find_map(|bits| of(*bits).filter(|choice| fit(choice.size()) != "no").min_by_key(|choice| choice.size())))
        .or_else(|| of(2).filter(|choice| fit(choice.size()) != "no").max_by_key(|choice| choice.size()))
        .or_else(|| choices.iter().min_by_key(|choice| choice.size()))
}

/// 큰 수를 읽기 쉽게: 3120000 → `312만`.
fn count(number: u64) -> String {
    match number {
        100_000_000.. => format!("{:.1}억", number as f64 / 1e8),
        10_000.. => format!("{}만", number / 10_000),
        1_000.. => format!("{},{:03}", number / 1_000, number % 1_000),
        _ => number.to_string(),
    }
}

impl HubModel {
    fn model(&self, choice: &Choice) -> Model {
        let note = [
            (!self.tools).then(|| "대화만 가능(파일 수정 불가)".to_string()),
            (!self.created.is_empty()).then(|| format!("{} 공개", self.created)),
            Some(format!("월 다운로드 {} 회", count(self.downloads))),
        ];
        Model {
            id: format!("hf:{}:{}", self.repo, choice.files[0].path),
            name: self.name.clone(),
            maker: self.maker.clone(),
            repo: self.repo.clone(),
            revision: self.revision.clone(),
            files: choice.files.clone(),
            license: self.license.clone(),
            note: note.into_iter().flatten().collect::<Vec<_>>().join(" · "),
            sparse: self.sparse,
            folder: folder(&self.repo),
            detail: format!("{} · {}", self.repo, choice.label),
        }
    }
}

// ───────────────────────── 접속 ─────────────────────────

fn get(agent: &ureq::Agent, url: &str, query: &[(&str, &str)]) -> Result<Value, String> {
    use std::io::Read;
    let mut request = agent.get(url).set("User-Agent", "Cypher");
    for (name, value) in query {
        request = request.query(name, value);
    }
    let response = request.call().map_err(|e| match e {
        ureq::Error::Status(429, _) => "허깅페이스의 요청 한도를 넘었습니다. 잠시 후 다시 시도해 주세요.".to_string(),
        ureq::Error::Status(code, _) => format!("허깅페이스가 목록을 보내지 않았습니다(HTTP {code})."),
        ureq::Error::Transport(_) => "허깅페이스에 연결하지 못했습니다. 인터넷 연결을 확인해 주세요.".to_string(),
    })?;
    let mut body = Vec::new();
    response.into_reader().take(MAX_ANSWER).read_to_end(&mut body).map_err(|_| "허깅페이스와의 연결이 끊겼습니다.".to_string())?;
    serde_json::from_slice(&body).map_err(|_| "허깅페이스의 응답을 읽지 못했습니다.".to_string())
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout(Duration::from_secs(40)).redirects(3).build()
}

fn listed(agent: &ureq::Agent, by: (&str, &str), sort: &str, limit: &str) -> Result<Vec<HubModel>, String> {
    let mut query = vec![by, ("filter", "gguf"), ("sort", sort), ("direction", "-1"), ("limit", limit)];
    query.extend(["gguf", "downloads", "gated", "cardData", "createdAt", "sha", "trendingScore", "pipeline_tag"].map(|name| ("expand[]", name)));
    Ok(get(agent, API, &query)?.as_array().into_iter().flatten().filter_map(entry).collect())
}

/// 저마다의 파일 목록을 몇 개씩 함께 받아 채운다. 받지 못했거나 열 만한 파일이 없는 것은 뺀다.
fn with_choices(agent: &ureq::Agent, models: Vec<HubModel>) -> Vec<HubModel> {
    /// 이미 본 저장소의 파일 목록(판이 같으면 바뀌지 않는다). 거듭 검색해도 요청 한도에 덜 걸린다.
    static SEEN: LazyLock<Mutex<HashMap<String, Vec<Choice>>>> = LazyLock::new(Default::default);
    let jobs = Mutex::new(models.into_iter().enumerate());
    let done = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| loop {
                let next = crate::rust_ide::lock(&jobs).next();
                let Some((index, mut model)) = next else { break };
                let place = format!("{}/tree/{}", model.repo, model.revision);
                let seen = crate::rust_ide::lock(&SEEN).get(&place).cloned();
                if let Some(seen) = seen {
                    model.choices = seen;
                } else if let Ok(tree) = get(agent, &format!("{API}/{place}"), &[("recursive", "true")]) {
                    model.choices = choices(&tree, model.params);
                    crate::rust_ide::lock(&SEEN).insert(place, model.choices.clone());
                }
                if !model.choices.is_empty() {
                    crate::rust_ide::lock(&done).push((index, model));
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap_or_else(|e| e.into_inner());
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, model)| model).collect()
}

fn read(path: &Path) -> Saved {
    fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

/// 인기 목록을 새로 받아 `path`에 저장한다. `room`은 이 PC가 모델에 쓸 수 있는 메모리.
pub fn refresh(path: &Path, room: u64) -> Result<(), String> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = crate::rust_ide::lock(&ONE);
    // 화면이 여럿이라 거의 함께 불렀으면 방금 받은 것을 쓴다.
    if now().saturating_sub(read(path).at) < 20 {
        return Ok(());
    }
    let agent = agent();
    let mut found: Vec<HubModel> = Vec::new();
    let mut places: HashMap<String, usize> = HashMap::new();
    let mut problem = None;
    for owner in TRUSTED {
        match listed(&agent, ("author", owner), "trendingScore", "30") {
            Ok(models) => {
                for model in models.into_iter().filter(|model| model.tools) {
                    match places.get(&key(&model.repo)) {
                        Some(at) => found[*at].score += model.score,
                        None => {
                            places.insert(key(&model.repo), found.len());
                            found.push(model);
                        }
                    }
                }
            }
            Err(e) => problem = Some(e),
        }
    }
    if found.is_empty() {
        return Err(problem.unwrap_or_else(|| "허깅페이스에서 받은 목록이 비어 있습니다.".into()));
    }
    // 가장 작게 줄여도(매개변수마다 약 2비트) 들어가지 않는 것은 파일 목록을 묻지 않는다.
    found.retain(|model| model.params / 4 <= room);
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    found.truncate(30);
    let models = with_choices(&agent, found);
    if models.is_empty() {
        return Err("허깅페이스에서 모델의 파일 목록을 불러오지 못했습니다.".into());
    }
    let saved = Saved { at: now(), engine: ENGINE_VERSION.into(), models };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(err)?;
    }
    crate::memo::write_safely(path, &serde_json::to_vec(&saved).map_err(err)?)
}

/// 저장해 둔 인기 목록에서 이 PC에 맞는 것들: (모델, 받은 때(없으면 0), 새로 받아야 하는지).
pub fn popular(path: &Path, fit: &dyn Fn(u64, bool) -> &'static str) -> (Vec<Model>, u64, bool) {
    let saved = read(path);
    let old = saved.engine != ENGINE_VERSION || now().saturating_sub(saved.at) > STALE || saved.at > now() + 60;
    let models = saved
        .models
        .iter()
        // 의료처럼 한 분야에만 맞춘 것은 검색으로만 찾는다.
        .filter(|model| !model.repo.to_lowercase().contains("medgemma"))
        .filter_map(|model| {
            let choice = choose(&model.choices, &|size| fit(size, model.sparse))?;
            (choice.size() >= SMALLEST && fit(choice.size(), model.sparse) != "no").then(|| model.model(choice))
        })
        .filter(is_safe)
        .take(POPULAR)
        .collect();
    (models, saved.at, old)
}

/// 허깅페이스의 이름은 거의 영어라, 한글로 적은 말을 거기서 쓰는 말로 바꾼다.
fn in_english(query: &str) -> String {
    const WORDS: [(&str, &str); 22] = [
        ("한국어", "korean"), ("한글", "korean"), ("코딩", "coder"), ("코더", "coder"), ("코드", "coder"), ("개발", "coder"), ("추론", "reasoning"), ("큐웬", "qwen"), ("퀜", "qwen"), ("젬마", "gemma"), ("라마", "llama"),
        ("딥시크", "deepseek"), ("미스트랄", "mistral"), ("데브스트랄", "devstral"), ("엑사원", "exaone"), ("네모트론", "nemotron"), ("그래니트", "granite"), ("파이", "phi"), ("하이퍼클로바", "hyperclova"), ("솔라", "solar"), ("카나나", "kanana"), ("모델", ""),
    ];
    let mut query = query.to_string();
    for (korean, english) in WORDS {
        query = query.replace(korean, &format!(" {english} "));
    }
    query.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 이름에 그 크기가 적혀 있는지: `4b`는 `Qwen3 4B`와 `Gemma 4 E4B`에 맞고, 한 번에 쓰는 크기인 `A4B`에는 맞지 않는다.
fn has_size(name: &str, size: &str) -> bool {
    name.to_lowercase().split([' ', '-', '_']).any(|word| word.trim_start_matches('e') == size)
}

/// 허깅페이스 전체에서 찾는다(많이 받는 순). 원본을 만들었거나 그대로 옮겨 올리는 곳의 것을 앞에 둔다.
pub fn search(query: &str, fit: &dyn Fn(u64, bool) -> &'static str) -> Result<Vec<Model>, String> {
    let query = query.trim().trim_start_matches("https://").trim_start_matches("huggingface.co/").trim_end_matches('/');
    if query.is_empty() || query.chars().count() > 100 {
        return Err("검색어를 100자 이내로 입력해 주세요.".into());
    }
    let query = in_english(query);
    // `4B`처럼 크기로 찾으면 `26B A4B`는 뺀다(이름의 일부만 같다).
    let size = query.split(' ').map(str::to_lowercase).find(|word| word.strip_suffix('b').is_some_and(|number| number.parse::<f32>().is_ok()));
    let agent = agent();
    let mut found = listed(&agent, ("search", &query), "downloads", "60")?;
    let owner = |model: &HubModel| model.repo.split('/').next().unwrap_or_default().to_string();
    let original = |model: &HubModel| TRUSTED.contains(&owner(model).as_str()) || maker(&owner(model)) != owner(model);
    // 원본을 옮겨 올리는 곳이 여럿이라 같은 모델이 되풀이되면 하나만 보인다.
    let mut seen = std::collections::HashSet::new();
    found.retain(|model| size.as_ref().is_none_or(|size| has_size(&model.name, size)) && (!original(model) || seen.insert(key(&model.repo))));
    found.sort_by_key(|model| !original(model));
    found.truncate(20);
    let found = with_choices(&agent, found);
    Ok(found.iter().filter_map(|model| Some(model.model(choose(&model.choices, &|size| fit(size, model.sparse))?))).filter(is_safe).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn file(path: &str, size: u64) -> Value {
        json!({ "type": "file", "path": path, "size": size, "lfs": { "oid": "a".repeat(64), "size": size } })
    }

    fn listing(repo: &str) -> Value {
        json!({ "id": repo, "sha": "b".repeat(40), "gated": false, "pipeline_tag": "image-text-to-text", "downloads": 3_129_709, "createdAt": "2026-12-18T01:02:03.000Z", "trendingScore": 5,
            "gguf": { "architecture": "qwen35", "total": 9_000_000_000u64, "chat_template": "{% if tools %}…" }, "cardData": { "license": "apache-2.0", "base_model": ["Qwen/Qwen3.5-9B"] } })
    }

    #[test]
    fn reads_only_chat_models_this_engine_can_open() {
        let model = entry(&listing("unsloth/Qwen3.5-9B-GGUF")).unwrap();
        assert_eq!((model.name.as_str(), model.maker.as_str(), model.license.as_str(), model.tools), ("Qwen3.5 9B", "Alibaba", "Apache 2.0", true));
        // 모르는 사람이 올린 것은 올린 사람의 이름으로 보인다.
        assert_eq!(entry(&listing("someone/Qwen3.5-9B-Better-GGUF")).unwrap().maker, "someone");
        for (name, value) in [("gated", json!("manual")), ("pipeline_tag", json!("text-to-image")), ("sha", json!("main")), ("id", json!("a/../b")), ("id", json!("unsloth/Qwen3-Embedding-8B-GGUF"))] {
            let mut item = listing("unsloth/Qwen3.5-9B-GGUF");
            item[name] = value;
            assert!(entry(&item).is_none(), "{name}");
        }
        let mut item = listing("unsloth/Qwen3.5-9B-GGUF");
        item["gguf"]["architecture"] = json!("someday");
        assert!(entry(&item).is_none());
    }

    #[test]
    fn names_that_could_leave_the_folder_are_refused() {
        for path in ["a.gguf", "UD-Q4/Big-Q4_K_M-00001-of-00002.gguf"] {
            assert!(is_file(path), "{path}");
        }
        for path in ["../a.gguf", "a/../../b.gguf", "a\\b.gguf", "C:/a.gguf", "/a.gguf", "a.gguf:x", "con.gguf", "a//b.gguf", "a.exe", ".gguf", "가.gguf", "a b.gguf", "a?.gguf"] {
            assert!(!is_file(path), "{path}");
        }
        let mut model = entry(&listing("unsloth/Qwen3.5-9B-GGUF")).unwrap();
        model.choices = choices(&json!([file("Qwen3.5-9B-Q4_K_M.gguf", 5)]), 0);
        let good = model.model(&model.choices[0]);
        assert!(is_safe(&good));
        assert_eq!(good.folder, "hf--unsloth--Qwen3.5-9B-GGUF");
        assert!(!is_safe(&Model { folder: "..".into(), ..good.clone() }));
        assert!(!is_safe(&Model { revision: "main".into(), ..good }));
    }

    #[test]
    fn finds_whole_models_and_their_sizes() {
        let found = choices(&json!([
            file("Qwen-Q8_0.gguf", 80), file("Qwen-UD-Q4_K_XL.gguf", 44), file("Qwen-Q4_K_M.gguf", 40), file("Qwen-BF16.gguf", 160), file("mmproj-F16.gguf", 3), file("mmproj-Q8_0.gguf", 3),
            file("MTP/dflash-Qwen-Q4_K_M.gguf", 4), file("imatrix-Q4.gguf", 1), file("big/Qwen-Q2_K-00002-of-00002.gguf", 11), file("big/Qwen-Q2_K-00001-of-00002.gguf", 12), file("Qwen-Q3_K_M-00001-of-00002.gguf", 15),
            json!({ "path": "Qwen-Q5_K_M.gguf", "size": 50 }), file("README.md", 1), file("Qwen-extra-Q4_0.gguf", 9),
        ]), 88);
        assert_eq!(found.iter().map(|choice| (choice.label.as_str(), choice.bits, choice.size())).collect::<Vec<_>>(), [("Q2_K", 2, 23), ("Q4_K_M", 4, 40), ("UD-Q4_K_XL", 4, 44), ("Q8_0", 8, 80)]);
        assert_eq!(found[0].files[0].path, "big/Qwen-Q2_K-00001-of-00002.gguf");
        assert_eq!(quant("gpt-oss-20b-mxfp4"), Some(("MXFP4".into(), 4)));
        assert_eq!(quant("Qwen3.5-4B-UD-IQ3_XXS"), Some(("UD-IQ3_XXS".into(), 3)));
        assert_eq!(quant("Qwen3.5-4B-F16"), None);
    }

    #[test]
    fn picks_the_size_that_fits_this_pc() {
        let all = choices(&json!([file("a-Q2_K.gguf", 20), file("a-Q3_K_M.gguf", 30), file("a-Q4_K_S.gguf", 38), file("a-Q4_K_M.gguf", 40), file("a-Q8_0.gguf", 80)]), 0);
        let pick = |gpu: u64, all_memory: u64| choose(&all, &|size| if size <= gpu { "gpu" } else if size <= all_memory { "slow" } else { "no" }).unwrap().label.clone();
        assert_eq!(pick(100, 100), "Q4_K_M");
        assert_eq!(pick(39, 100), "Q4_K_S");
        assert_eq!(pick(33, 100), "Q3_K_M");
        assert_eq!(pick(5, 100), "Q4_K_S");
        assert_eq!(pick(25, 100), "Q4_K_S", "2비트가 다 들어가도 4비트를 나누어 돌린다");
        assert_eq!(pick(5, 25), "Q2_K");
        assert_eq!(pick(1, 2), "Q2_K");
    }

    #[test]
    fn small_helpers() {
        assert_eq!([count(312), count(3_120), count(3_129_709), count(123_456_789)], ["312", "3,120", "312만", "1.2억"]);
        assert_eq!(title("ggml-org/gemma-4-E2B-it-GGUF"), "Gemma 4 E2B");
        assert_eq!(title("google/gemma-4-12b-it-qat-q4_0-gguf"), "Gemma 4 12B QAT");
        assert_eq!(title("ggml-org/gpt-oss-20b-GGUF"), "gpt-oss 20B");
        assert_eq!(key("google/gemma-4-12B-it-qat-q4_0-gguf"), key("unsloth/gemma-4-12b-it-GGUF"));
        assert!(has_size("Qwen3 4B", "4b") && has_size("Gemma 4 E4B", "4b") && !has_size("Gemma 4 26B A4B", "4b") && !has_size("Qwen3 14B", "4b"));
        assert_eq!([license("llama3.2"), license("gemma"), license("mit")], ["Llama 3.2 라이선스", "Gemma 라이선스", "MIT"]);
        assert_eq!([in_english("한국어 코딩 모델"), in_english("Qwen3.5 9B"), in_english("젬마4")], ["korean coder", "Qwen3.5 9B", "gemma 4"]);
        assert_eq!(key("unsloth/Qwen3.5-9B-GGUF"), key("ggml-org/qwen3.5-9b-gguf"));
        assert!(is_sparse("a/Qwen4-35B-A3B-GGUF", "qwen4exp") && is_sparse("a/Agent-Venus-35BA3B", "x") && is_sparse("a/b", "qwen35moe"));
        assert!(!is_sparse("a/Llama-3.1-8B", "llama") && !is_sparse("a/gemma-4-12B", "gemma4"));
        assert!(KNOWN.split(' ').count() > 100 && KNOWN.contains("qwen35 "));
    }
}
