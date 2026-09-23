//! テンプレート・ジョブの書き出しと取り込み (SPEC §11)。
//!
//! 取り込みの入口には Drag & Drop も含まれるため、拡張子や置き場所を当てにできない。
//! そこで書き出しファイルには `kind` と `formatVersion` を持たせ、
//! 中身だけで種別を判定できるようにしてある。

use crate::error::{AppError, Result};
use crate::model::*;
use crate::{template, util};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;

/// 書き出しファイルの形式バージョン。互換性を壊す変更のときだけ上げる。
pub const BUNDLE_FORMAT_VERSION: u32 = 1;

pub const KIND_TEMPLATES: &str = "comfyclient.templates";
pub const KIND_JOBS: &str = "comfyclient.jobs";

/// 判定できなかったときの案内。取り込める 3 種類を挙げる。
const UNSUPPORTED: &str = "取り込める JSON ではありません。ComfyUI の「Export (API)」出力、\
                           ジョブテンプレート (*.jobtemplate.json)、\
                           ComfyClient の書き出しファイルのいずれかを指定してください。";

// ---------------------------------------------------------------------------
// 交換フォーマット
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
}

impl Default for AppInfo {
    fn default() -> Self {
        AppInfo {
            name: "ComfyClient".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        }
    }
}

/// 書き出しファイルの中身。`kind` で templates / jobs を区別する。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bundle {
    pub kind: String,
    pub format_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<AppInfo>,
    #[serde(default)]
    pub exported_at: String,
    /// `kind = jobs` のときは各ジョブのスナップショット (SPEC §4.3) が入る。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub templates: Vec<JobTemplate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jobs: Vec<ExportedJob>,
}

/// 書き出されたジョブ。実行結果は持たない（SPEC §11.3）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportedJob {
    pub name: String,
    pub template_id: String,
    #[serde(default)]
    pub template_name: String,
    /// スナップショットを引き当てるための更新時刻。
    /// テンプレートを編集したあとのジョブと前のジョブが混在すると、
    /// 同じ ID のテンプレートが版違いで複数入るため ID だけでは足りない。
    #[serde(default)]
    pub template_updated_at: String,
    #[serde(default)]
    pub param_values: ParamValues,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_retry: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<i64>,
}

/// 取り込もうとしている JSON の正体。
#[derive(Debug)]
pub enum Incoming {
    /// ComfyUI の Export (API) 出力。テンプレートの骨組みにする。
    Source(Value),
    /// 単体のジョブテンプレート（テンプレートフォルダに置かれるファイルと同じ形）
    Template(Box<JobTemplate>),
    /// ComfyClient の書き出しファイル
    Bundle(Box<Bundle>),
}

impl Incoming {
    pub fn kind(&self) -> &'static str {
        match self {
            Incoming::Source(_) => "source",
            Incoming::Template(_) => "template",
            Incoming::Bundle(b) if b.kind == KIND_JOBS => "jobs",
            Incoming::Bundle(_) => "templates",
        }
    }

    pub fn template_count(&self) -> usize {
        match self {
            Incoming::Source(_) => 1,
            Incoming::Template(_) => 1,
            Incoming::Bundle(b) => b.templates.len(),
        }
    }

    pub fn job_count(&self) -> usize {
        match self {
            Incoming::Bundle(b) => b.jobs.len(),
            _ => 0,
        }
    }
}

// ---------------------------------------------------------------------------
// 判定
// ---------------------------------------------------------------------------

/// JSON の中身から種別を判定する。
pub fn detect(v: Value) -> Result<Incoming> {
    let Some(obj) = v.as_object() else {
        return Err(AppError::Input(UNSUPPORTED.into()));
    };

    if let Some(kind) = obj.get("kind").and_then(|k| k.as_str()) {
        if kind != KIND_TEMPLATES && kind != KIND_JOBS {
            return Err(AppError::Input(format!(
                "`kind` が `{kind}` の書き出しファイルは取り込めません"
            )));
        }
        let bundle: Bundle = serde_json::from_value(v)
            .map_err(|e| AppError::Input(format!("書き出しファイルとして読めません: {e}")))?;
        if bundle.format_version > BUNDLE_FORMAT_VERSION {
            return Err(AppError::Input(format!(
                "より新しい形式 (formatVersion {}) の書き出しファイルです。\
                 ComfyClient を更新してください。",
                bundle.format_version
            )));
        }
        return Ok(Incoming::Bundle(Box::new(bundle)));
    }

    // テンプレートは `source` を持つ。`nodes` を持つ Export (API) 出力と衝突しない。
    if obj.contains_key("source")
        && (obj.contains_key("parameters") || obj.contains_key("formatVersion"))
    {
        let tpl: JobTemplate = serde_json::from_value(v)
            .map_err(|e| AppError::Input(format!("ジョブテンプレートとして読めません: {e}")))?;
        if tpl.format_version > TEMPLATE_FORMAT_VERSION {
            return Err(AppError::Input(format!(
                "より新しい形式 (formatVersion {}) のジョブテンプレートです。\
                 ComfyClient を更新してください。",
                tpl.format_version
            )));
        }
        return Ok(Incoming::Template(Box::new(tpl)));
    }

    if obj.contains_key("nodes") && obj.contains_key("links") {
        return Err(AppError::Input(
            "ComfyUI の通常の保存形式（nodes/links を含む）です。\
             「Export (API)」で書き出した JSON を指定してください。"
                .into(),
        ));
    }

    if template::looks_like_api_format(&v) {
        return Ok(Incoming::Source(v));
    }

    Err(AppError::Input(UNSUPPORTED.into()))
}

pub fn read_file(path: &Path) -> Result<Incoming> {
    let text = std::fs::read_to_string(path)?;
    let v: Value = serde_json::from_str(&text)
        .map_err(|e| AppError::Input(format!("JSON として読めません: {e}")))?;
    detect(v)
}

// ---------------------------------------------------------------------------
// 書き出し
// ---------------------------------------------------------------------------

/// 書き出し用にテンプレートから環境依存の情報を落とす。
///
/// `choices` は `/object_info` から取った、その環境にあるモデルや
/// サンプラーの一覧 (SPEC §5.5)。顔ぶれは環境ごとに違うので、持ち出しても
/// 「選択肢にありません」と言われるだけで役に立たない。取り込んだ側で
/// 「選択肢を ComfyUI から更新」すれば、その環境の一覧が入る。
pub fn for_export(tpl: &JobTemplate) -> JobTemplate {
    let mut out = tpl.clone();
    for p in &mut out.parameters {
        p.options.choices = None;
    }
    out
}

pub fn templates_bundle(templates: Vec<JobTemplate>) -> Bundle {
    Bundle {
        kind: KIND_TEMPLATES.into(),
        format_version: BUNDLE_FORMAT_VERSION,
        app: Some(AppInfo::default()),
        exported_at: util::now_iso(),
        templates: templates.iter().map(for_export).collect(),
        jobs: Vec::new(),
    }
}

pub fn jobs_bundle(jobs: Vec<ExportedJob>, templates: Vec<JobTemplate>) -> Bundle {
    Bundle {
        kind: KIND_JOBS.into(),
        format_version: BUNDLE_FORMAT_VERSION,
        app: Some(AppInfo::default()),
        exported_at: util::now_iso(),
        templates: templates.iter().map(for_export).collect(),
        jobs,
    }
}

/// ジョブから書き出し用の表現を作る。実行結果は持ち出さない (SPEC §11.3)。
pub fn to_exported_job(job: &Job, snapshot: &JobTemplate) -> ExportedJob {
    ExportedJob {
        name: job.name.clone(),
        template_id: job.template_id.clone(),
        template_name: snapshot.name.clone(),
        template_updated_at: snapshot.updated_at.clone(),
        param_values: job.param_values.clone(),
        max_retry: Some(job.max_retry),
        priority: Some(job.priority),
    }
}

/// 人が読める形で JSON を書き出す。途中で落ちても既存ファイルを壊さないよう、
/// 一時ファイルに書いてから置き換える。
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let text = serde_json::to_string_pretty(value)?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    // rename は宛先があっても上書きする（Windows でも同一ボリュームなら可）
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e.into())
        }
    }
}

// ---------------------------------------------------------------------------
// 取り込み
// ---------------------------------------------------------------------------

/// 取り込み結果。UI に何が起きたかを伝えるために使う。
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportOutcome {
    /// `source` / `template` / `templates` / `jobs`
    pub kind: String,
    pub templates_added: usize,
    /// 同じ内容が既にあったため飛ばした数
    pub templates_skipped: usize,
    pub jobs_added: usize,
    /// 追加したテンプレートの ID（取り込み直後に選択させるため）
    pub template_ids: Vec<String>,
}

/// テンプレートをテンプレートフォルダへ取り込む。
///
/// 同じ ID のテンプレートが既にある場合、既存を上書きしない。
/// テンプレートは手で作り込んだ資産であり、取り込みで失うと痛手が大きいため、
/// 内容が違えば別 ID の写しとして追加する。
pub fn install_templates(dir: &Path, incoming: &[JobTemplate]) -> Result<(Vec<String>, usize)> {
    // 1 件でも不正なら何も書かずに止める。中途半端に入るより分かりやすい。
    for tpl in incoming {
        template::validate_for_save(tpl)?;
        if !tpl.source.is_object() {
            return Err(AppError::Input(format!(
                "テンプレート「{}」の基本ソースが JSON オブジェクトではありません",
                tpl.name
            )));
        }
    }

    let existing = template::load_all(dir);
    let mut known: HashSet<String> = existing.iter().map(|(_, t)| t.id.clone()).collect();
    let mut added = Vec::new();
    let mut skipped = 0;

    for tpl in incoming {
        let same = existing
            .iter()
            .find(|(_, t)| t.id == tpl.id)
            .map(|(_, t)| t.updated_at == tpl.updated_at && t.name == tpl.name)
            .unwrap_or(false);
        if same {
            skipped += 1;
            continue;
        }

        let mut tpl = tpl.clone();
        if tpl.id.trim().is_empty() {
            // 手で書いたファイルには ID が無いこともある
            tpl.id = util::new_id();
        } else if known.contains(&tpl.id) {
            tpl.id = util::new_id();
            tpl.name = format!("{}（取り込み）", tpl.name);
        }
        known.insert(tpl.id.clone());
        template::save(dir, &tpl)?;
        added.push(tpl.id);
    }
    Ok((added, skipped))
}

/// 書き出しファイルのジョブを、取り込み用の `(ジョブ, スナップショット)` に変換する。
///
/// 状態は必ず「未実行」になる。実行結果は持ち出していないうえ、出力は
/// 書き出した側の ComfyUI にしかないため、完了として取り込んでも意味がない。
pub fn jobs_from_bundle(
    bundle: &Bundle,
    default_max_retry: i64,
) -> Result<Vec<(Job, JobTemplate)>> {
    let mut out = Vec::with_capacity(bundle.jobs.len());
    for ex in &bundle.jobs {
        let snapshot = find_snapshot(&bundle.templates, &ex.template_id, &ex.template_updated_at)
            .ok_or_else(|| {
            AppError::Input(format!(
                "ジョブ「{}」のテンプレートがファイルに含まれていません",
                ex.name
            ))
        })?;
        let now = util::now_iso();
        out.push((
            Job {
                id: util::new_id(),
                name: if ex.name.trim().is_empty() {
                    format!("{} {}", snapshot.name, now)
                } else {
                    ex.name.clone()
                },
                template_id: snapshot.id.clone(),
                template_name: snapshot.name.clone(),
                param_values: ex.param_values.clone(),
                resolved_values: None,
                resolved_prompt: None,
                state: JobState::Pending,
                result: None,
                failure_kind: None,
                prompt_id: None,
                client_id: None,
                attempt: 0,
                max_retry: ex.max_retry.unwrap_or(default_max_retry).max(0),
                priority: ex.priority.unwrap_or(0),
                error_message: None,
                outputs: None,
                created_at: now.clone(),
                updated_at: now,
                started_at: None,
                finished_at: None,
                duration_ms: None,
                deleted_at: None,
            },
            snapshot.clone(),
        ));
    }
    Ok(out)
}

/// 版まで一致するものを優先し、無ければ同じ ID の最も新しいものを使う。
/// 後者は手で編集されたファイルを受け入れるための逃げ道。
fn find_snapshot<'a>(
    templates: &'a [JobTemplate],
    id: &str,
    updated_at: &str,
) -> Option<&'a JobTemplate> {
    templates
        .iter()
        .find(|t| t.id == id && t.updated_at == updated_at)
        .or_else(|| {
            templates
                .iter()
                .filter(|t| t.id == id)
                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
        })
}

/// ジョブが参照するテンプレートのうち、ローカルに無いものを選ぶ。
///
/// 取り込んだジョブからテンプレートを辿れないと、ジョブの追加も
/// 最新定義での作り直し (SPEC §4.3) もできなくなるため、併せて入れる。
pub fn missing_templates(dir: &Path, rows: &[(Job, JobTemplate)]) -> Vec<JobTemplate> {
    let local: HashSet<String> = template::load_all(dir)
        .into_iter()
        .map(|(_, t)| t.id)
        .collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (_, tpl) in rows {
        if local.contains(&tpl.id) || !seen.insert(tpl.id.clone()) {
            continue;
        }
        out.push(tpl.clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("comfyclient-xchg-{}", util::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_source() -> Value {
        json!({
            "3": { "class_type": "KSampler", "inputs": { "seed": 1, "steps": 20 } }
        })
    }

    fn sample_template(id: &str, name: &str, updated_at: &str) -> JobTemplate {
        JobTemplate {
            format_version: TEMPLATE_FORMAT_VERSION,
            id: id.into(),
            name: name.into(),
            description: None,
            created_at: "2026-01-01T00:00:00.000+09:00".into(),
            updated_at: updated_at.into(),
            source: sample_source(),
            parameters: vec![
                ParamDef {
                    id: "seed".into(),
                    pointer: "/3/inputs/seed".into(),
                    label: "シード".into(),
                    ty: ParamType::Seed,
                    required: false,
                    default: None,
                    group: None,
                    order: 0,
                    pinned: true,
                    options: ParamOptions::default(),
                },
                // 選択肢はその環境にあるモデルの一覧。書き出しでは落とす
                ParamDef {
                    id: "ckpt".into(),
                    pointer: "/4/inputs/ckpt_name".into(),
                    label: "モデル".into(),
                    ty: ParamType::Enum,
                    required: true,
                    default: None,
                    group: None,
                    order: 1,
                    pinned: false,
                    options: ParamOptions {
                        choices: Some(vec!["local-only.safetensors".into()]),
                        ..Default::default()
                    },
                },
            ],
            defaults: TemplateDefaults::default(),
        }
    }

    /// 3 種類の JSON を中身だけで見分けられること。
    #[test]
    fn detects_each_kind_by_content() {
        assert_eq!(detect(sample_source()).unwrap().kind(), "source");

        let tpl = sample_template("t1", "tpl", "2026-01-01T00:00:00.000+09:00");
        let as_value = serde_json::to_value(&tpl).unwrap();
        assert_eq!(detect(as_value).unwrap().kind(), "template");

        let bundle = templates_bundle(vec![tpl.clone()]);
        let detected = detect(serde_json::to_value(&bundle).unwrap()).unwrap();
        assert_eq!(detected.kind(), "templates");
        assert_eq!(detected.template_count(), 1);

        let jobs = jobs_bundle(
            vec![ExportedJob {
                name: "job".into(),
                template_id: "t1".into(),
                template_name: "tpl".into(),
                template_updated_at: tpl.updated_at.clone(),
                param_values: ParamValues::new(),
                max_retry: None,
                priority: None,
            }],
            vec![tpl],
        );
        let detected = detect(serde_json::to_value(&jobs).unwrap()).unwrap();
        assert_eq!(detected.kind(), "jobs");
        assert_eq!(detected.job_count(), 1);
    }

    /// UI 形式と無関係な JSON は、それぞれ違う案内で弾くこと。
    #[test]
    fn rejects_ui_format_and_garbage() {
        let ui = json!({ "nodes": [], "links": [] });
        let err = detect(ui).unwrap_err().to_string();
        assert!(err.contains("Export (API)"), "{err}");

        let garbage = json!({ "hello": "world" });
        assert!(detect(garbage).is_err());
    }

    /// 未来のバージョンは黙って読まずに、更新を促して止めること。
    #[test]
    fn rejects_newer_format_version() {
        let mut bundle = templates_bundle(vec![]);
        bundle.format_version = BUNDLE_FORMAT_VERSION + 1;
        let err = detect(serde_json::to_value(&bundle).unwrap())
            .unwrap_err()
            .to_string();
        assert!(err.contains("formatVersion"), "{err}");
    }

    /// 同じ内容は飛ばし、同じ ID で内容が違うものは別 ID の写しとして入れること。
    #[test]
    fn install_never_overwrites_existing_templates() {
        let dir = temp_dir();
        let tpl = sample_template("t1", "tpl", "2026-01-01T00:00:00.000+09:00");

        let (added, skipped) = install_templates(&dir, std::slice::from_ref(&tpl)).unwrap();
        assert_eq!((added.len(), skipped), (1, 0));

        // 同じものをもう一度 → 増えない
        let (added, skipped) = install_templates(&dir, std::slice::from_ref(&tpl)).unwrap();
        assert_eq!((added.len(), skipped), (0, 1));
        assert_eq!(template::load_all(&dir).len(), 1);

        // 同じ ID・違う内容 → 既存は残したまま別 ID で追加
        let edited = sample_template("t1", "tpl", "2026-02-02T00:00:00.000+09:00");
        let (added, skipped) = install_templates(&dir, &[edited]).unwrap();
        assert_eq!((added.len(), skipped), (1, 0));
        assert_ne!(added[0], "t1");

        let all = template::load_all(&dir);
        assert_eq!(all.len(), 2);
        assert!(all.iter().any(|(_, t)| t.id == "t1"));

        let _ = std::fs::remove_dir_all(dir);
    }

    /// 版違いのスナップショットが混ざっていても、ジョブごとに正しい版を引くこと。
    #[test]
    fn jobs_pick_their_own_template_version() {
        let old = sample_template("t1", "旧", "2026-01-01T00:00:00.000+09:00");
        let new = sample_template("t1", "新", "2026-02-02T00:00:00.000+09:00");
        let bundle = jobs_bundle(
            vec![
                ExportedJob {
                    name: "old job".into(),
                    template_id: "t1".into(),
                    template_name: "旧".into(),
                    template_updated_at: old.updated_at.clone(),
                    param_values: ParamValues::new(),
                    max_retry: None,
                    priority: None,
                },
                ExportedJob {
                    name: "new job".into(),
                    template_id: "t1".into(),
                    template_name: "新".into(),
                    template_updated_at: new.updated_at.clone(),
                    param_values: ParamValues::new(),
                    max_retry: Some(5),
                    priority: Some(3),
                },
            ],
            vec![old.clone(), new.clone()],
        );

        let rows = jobs_from_bundle(&bundle, 2).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].1.updated_at, old.updated_at);
        assert_eq!(rows[1].1.updated_at, new.updated_at);
        // 状態は必ず未実行から始まる
        assert!(rows.iter().all(|(j, _)| j.state == JobState::Pending));
        assert_eq!(rows[0].0.max_retry, 2);
        assert_eq!((rows[1].0.max_retry, rows[1].0.priority), (5, 3));
        // ID は振り直す
        assert_ne!(rows[0].0.id, rows[1].0.id);
    }

    /// テンプレートが入っていないジョブは、理由の分かる形で弾くこと。
    #[test]
    fn jobs_without_their_template_are_rejected() {
        let bundle = jobs_bundle(
            vec![ExportedJob {
                name: "orphan".into(),
                template_id: "missing".into(),
                template_name: String::new(),
                template_updated_at: String::new(),
                param_values: ParamValues::new(),
                max_retry: None,
                priority: None,
            }],
            vec![],
        );
        let err = jobs_from_bundle(&bundle, 2).unwrap_err().to_string();
        assert!(err.contains("orphan"), "{err}");
    }

    /// ローカルに無いテンプレートだけを補うこと。
    #[test]
    fn missing_templates_skips_ones_already_present() {
        let dir = temp_dir();
        let present = sample_template("t1", "あり", "2026-01-01T00:00:00.000+09:00");
        install_templates(&dir, std::slice::from_ref(&present)).unwrap();

        let absent = sample_template("t2", "なし", "2026-01-01T00:00:00.000+09:00");
        let bundle = jobs_bundle(
            vec![
                ExportedJob {
                    name: "a".into(),
                    template_id: "t1".into(),
                    template_name: "あり".into(),
                    template_updated_at: present.updated_at.clone(),
                    param_values: ParamValues::new(),
                    max_retry: None,
                    priority: None,
                },
                ExportedJob {
                    name: "b".into(),
                    template_id: "t2".into(),
                    template_name: "なし".into(),
                    template_updated_at: absent.updated_at.clone(),
                    param_values: ParamValues::new(),
                    max_retry: None,
                    priority: None,
                },
            ],
            vec![present, absent],
        );
        let rows = jobs_from_bundle(&bundle, 2).unwrap();
        let missing = missing_templates(&dir, &rows);
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].id, "t2");

        let _ = std::fs::remove_dir_all(dir);
    }

    /// 選択肢は環境依存なので書き出さないこと。
    /// パラメータの定義そのものは残す（型や必須指定まで失っては困る）。
    #[test]
    fn export_drops_environment_specific_choices() {
        let tpl = sample_template("t1", "tpl", "2026-01-01T00:00:00.000+09:00");
        assert!(
            tpl.parameters[1].options.choices.is_some(),
            "元は持っている"
        );

        let exported = for_export(&tpl);
        assert!(exported.parameters[1].options.choices.is_none());
        assert_eq!(exported.parameters[1].ty, ParamType::Enum);
        assert!(exported.parameters[1].required);

        // 封筒に入れるときも落ちること（書き出し口ごとに忘れないように）
        for bundle in [
            templates_bundle(vec![tpl.clone()]),
            jobs_bundle(Vec::new(), vec![tpl.clone()]),
        ] {
            let text = serde_json::to_string(&bundle).unwrap();
            assert!(!text.contains("local-only.safetensors"), "{text}");
        }
    }

    /// ジョブをファイルへ書き出して読み戻せること。
    /// 指定 (SPEC §4.4) はそのまま残り、状態は未実行に戻る。
    #[test]
    fn jobs_round_trip_through_a_file() {
        let dir = temp_dir();
        let path = dir.join("out.jobs.json");
        let tpl = sample_template("t1", "tpl", "2026-01-01T00:00:00.000+09:00");

        let mut values = ParamValues::new();
        values.insert("seed".into(), json!({ "mode": "random" }));
        values.insert("steps".into(), json!(30));

        let now = util::now_iso();
        let job = Job {
            id: "j1".into(),
            name: "夕景 #01".into(),
            template_id: "t1".into(),
            template_name: "tpl".into(),
            param_values: values.clone(),
            resolved_values: None,
            resolved_prompt: None,
            // 完了したジョブを書き出しても、取り込み側では未実行から始まる
            state: JobState::Completed,
            result: Some(JobResult::Success),
            failure_kind: None,
            prompt_id: Some("p1".into()),
            client_id: None,
            attempt: 1,
            max_retry: 4,
            priority: 7,
            error_message: None,
            outputs: Some(json!({ "9": { "images": [] } })),
            created_at: now.clone(),
            updated_at: now,
            started_at: None,
            finished_at: None,
            duration_ms: Some(1234),
            deleted_at: None,
        };

        let bundle = jobs_bundle(vec![to_exported_job(&job, &tpl)], vec![tpl.clone()]);
        write_json(&path, &bundle).unwrap();

        // 実行結果はファイルに残さない
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("p1"), "{text}");
        assert!(!text.contains("images"), "{text}");

        let Incoming::Bundle(read) = read_file(&path).unwrap() else {
            panic!("jobs bundle として読めること");
        };
        let rows = jobs_from_bundle(&read, 2).unwrap();
        assert_eq!(rows.len(), 1);
        let (imported, snapshot) = &rows[0];
        assert_eq!(imported.name, "夕景 #01");
        assert_eq!(imported.param_values, values);
        assert_eq!((imported.max_retry, imported.priority), (4, 7));
        assert_eq!(imported.state, JobState::Pending);
        assert!(imported.result.is_none());
        assert!(imported.outputs.is_none());
        assert_ne!(imported.id, "j1");
        assert_eq!(snapshot.updated_at, tpl.updated_at);

        let _ = std::fs::remove_dir_all(dir);
    }

    /// 書き出したファイルをそのまま読み戻せること。
    #[test]
    fn round_trips_through_a_file() {
        let dir = temp_dir();
        let path = dir.join("out.jobtemplates.json");
        let tpl = sample_template("t1", "tpl", "2026-01-01T00:00:00.000+09:00");
        write_json(&path, &templates_bundle(vec![tpl.clone()])).unwrap();

        let incoming = read_file(&path).unwrap();
        assert_eq!(incoming.kind(), "templates");
        match incoming {
            Incoming::Bundle(b) => {
                assert_eq!(b.templates.len(), 1);
                assert_eq!(b.templates[0].parameters[0].pointer, "/3/inputs/seed");
                assert!(b.app.is_some());
            }
            _ => panic!("bundle として読めること"),
        }

        let _ = std::fs::remove_dir_all(dir);
    }
}
