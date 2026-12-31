mod catalog;

use serde::de::{Error, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Number, Value, value::RawValue};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;

type Result<T> = std::result::Result<T, String>;
const MAX_INPUT_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Input {
    schema_version: u32,
    extract_version: String,
    mapping_version: String,
    #[serde(deserialize_with = "unique_fields")]
    sources: BTreeMap<String, Source>,
    mappings: Vec<Mapping>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Source {
    endpoint: Endpoint,
    captured_at: Option<Number>,
    response: Box<RawValue>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Endpoint {
    ModelsFree,
    Models,
    ModelDetail,
    CodingAgents,
    TextToImage,
    ImageEditing,
    TextToVideo,
    ImageToVideo,
    TextToVideoAudio,
    ImageToVideoAudio,
    TextToSpeech,
    SpeechToSpeech,
    SpeechToText,
    MusicInstrumental,
    MusicWithVocals,
}

#[derive(Clone, Copy, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Model,
    CodingAgent,
    TextToImage,
    ImageEditing,
    TextToVideo,
    ImageToVideo,
    TextToVideoAudio,
    ImageToVideoAudio,
    TextToSpeech,
    SpeechToSpeech,
    SpeechToText,
    MusicInstrumental,
    MusicWithVocals,
}

impl Endpoint {
    fn kind(self) -> Kind {
        match self {
            Self::ModelsFree | Self::Models | Self::ModelDetail => Kind::Model,
            Self::CodingAgents => Kind::CodingAgent,
            Self::TextToImage => Kind::TextToImage,
            Self::ImageEditing => Kind::ImageEditing,
            Self::TextToVideo => Kind::TextToVideo,
            Self::ImageToVideo => Kind::ImageToVideo,
            Self::TextToVideoAudio => Kind::TextToVideoAudio,
            Self::ImageToVideoAudio => Kind::ImageToVideoAudio,
            Self::TextToSpeech => Kind::TextToSpeech,
            Self::SpeechToSpeech => Kind::SpeechToSpeech,
            Self::SpeechToText => Kind::SpeechToText,
            Self::MusicInstrumental => Kind::MusicInstrumental,
            Self::MusicWithVocals => Kind::MusicWithVocals,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Candidate {
    model: String,
    effort: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    kind: Kind,
    record_id: String,
    candidate: Candidate,
}

#[derive(Serialize)]
struct Record<'a> {
    source: &'a str,
    record_id: String,
    pointer: String,
    candidate: Option<&'a Candidate>,
    performance_bucket_date: Option<String>,
    metrics: BTreeMap<String, Metric>,
    numeric_fields_without_definition: Vec<String>,
}

#[derive(Serialize)]
struct Metric {
    value: Option<Number>,
    state: State,
    unit: &'static str,
    direction: catalog::Direction,
    weight_group: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Measured,
    Null,
    Absent,
}

#[derive(Serialize)]
struct Output<'a> {
    schema_version: u32,
    catalog_version: u32,
    input: &'a Input,
    records: Vec<Record<'a>>,
}

fn token(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

fn import(input: &Input) -> Result<Output<'_>> {
    if input.schema_version != 1
        || !token(&input.extract_version)
        || !token(&input.mapping_version)
        || input.sources.is_empty()
    {
        return Err("expected schema version 1, version tokens and at least one source".into());
    }
    let mut mappings = BTreeMap::new();
    for mapping in &input.mappings {
        let candidate = &mapping.candidate;
        if !token(&mapping.record_id) || !token(&candidate.model) || !token(&candidate.effort) {
            return Err("expected record ID, model and effort tokens".into());
        }
        let key = (mapping.kind, mapping.record_id.as_str());
        if mappings.insert(key, candidate).is_some() {
            return Err("duplicate mapping for source record".into());
        }
    }

    let mut records = Vec::new();
    let mut matched = BTreeSet::new();
    let mut shared_agent_ids = BTreeSet::new();
    for (name, source) in &input.sources {
        if !token(name) {
            return Err("expected a source name token".into());
        }
        let mut body = decode_json(source.response.get(), 0)?;
        let data = body
            .as_object_mut()
            .and_then(|object| object.remove("data"))
            .ok_or("source response requires data")?;
        let kind = source.endpoint.kind();
        let data = match (source.endpoint, data) {
            (Endpoint::ModelDetail, row @ Value::Object(_)) => vec![("/data".into(), row)],
            (endpoint, Value::Array(rows)) if !matches!(endpoint, Endpoint::ModelDetail) => rows
                .into_iter()
                .enumerate()
                .map(|(index, row)| (format!("/data/{index}"), row))
                .collect(),
            _ => return Err("unexpected response data shape for endpoint".into()),
        };
        let mut ids = BTreeSet::new();
        for (pointer, row) in data {
            let id = row
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| token(id))
                .ok_or("expected source record ID")?;
            if !ids.insert(id.to_owned()) {
                return Err("duplicate record ID within a source".into());
            }
            let mut candidate = mappings.get(&(kind, id)).copied();
            if candidate.is_some() {
                matched.insert((kind, id.to_owned()));
            }
            if kind == Kind::CodingAgent {
                if let Some(parent) = row.get("variant_of").and_then(Value::as_str) {
                    shared_agent_ids.insert(parent.to_owned());
                }
                if let Some(mapped) = candidate {
                    if row.get("is_router") == Some(&Value::Bool(true)) {
                        return Err("coding agent mapping requires a single-model row".into());
                    }
                    if !exact_agent_observation(&row, mapped) {
                        candidate = None;
                    }
                }
            }
            let metrics = catalog::metrics(kind, &row)?;
            let mut uncovered = Vec::new();
            uncovered_numbers(&row, "", &metrics, &mut uncovered);
            records.push(Record {
                source: name,
                record_id: id.into(),
                pointer,
                candidate,
                performance_bucket_date: performance_bucket_date(&row)?,
                metrics,
                numeric_fields_without_definition: uncovered,
            });
        }
    }
    if matched.len() != mappings.len() {
        return Err("mapping refers to a record absent from the extract".into());
    }
    for record in &mut records {
        if input.sources[record.source].endpoint.kind() == Kind::CodingAgent
            && shared_agent_ids.contains(&record.record_id)
        {
            record.candidate = None;
        }
    }
    Ok(Output {
        schema_version: 1,
        catalog_version: 1,
        input,
        records,
    })
}

fn exact_agent_observation(row: &Value, candidate: &Candidate) -> bool {
    row.get("is_router") == Some(&Value::Bool(false))
        && row.get("variant_of") == Some(&Value::Null)
        && row
            .pointer("/model/slug")
            .and_then(Value::as_str)
            .is_some_and(token)
        && row.pointer("/model/effort").and_then(Value::as_str) == Some(candidate.effort.as_str())
        && ["/model_label", "/model/name"]
            .into_iter()
            .all(|path| match row.pointer(path) {
                None | Some(Value::Null) => true,
                Some(Value::String(label)) => {
                    !label.to_ascii_lowercase().contains("default fallback")
                }
                Some(_) => false,
            })
}

fn performance_bucket_date(row: &Value) -> Result<Option<String>> {
    let date = match row.pointer("/performance_v3/bucket_date") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(date)) => date,
        Some(_) => {
            return Err("expected calendar date or null at /performance_v3/bucket_date".into());
        }
    };
    let valid = date.len() == 10
        && date.bytes().enumerate().all(|(index, byte)| {
            if index == 4 || index == 7 {
                byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        })
        && chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok();
    if !valid {
        return Err("expected a YYYY-MM-DD calendar date at /performance_v3/bucket_date".into());
    }
    Ok(Some(date.clone()))
}

fn unique_fields<'de, D, V>(deserializer: D) -> std::result::Result<BTreeMap<String, V>, D::Error>
where
    D: Deserializer<'de>,
    V: Deserialize<'de>,
{
    struct UniqueFields<V>(std::marker::PhantomData<V>);

    impl<'de, V: Deserialize<'de>> Visitor<'de> for UniqueFields<V> {
        type Value = BTreeMap<String, V>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("an object with unique keys")
        }

        fn visit_map<A: MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut fields = BTreeMap::new();
            while let Some((key, value)) = map.next_entry()? {
                if fields.insert(key, value).is_some() {
                    return Err(A::Error::custom("duplicate object key"));
                }
            }
            Ok(fields)
        }
    }

    deserializer.deserialize_map(UniqueFields(std::marker::PhantomData))
}

fn decode_json(json: &str, depth: u8) -> Result<Value> {
    if depth > 64 {
        return Err("source response exceeds nesting limit".into());
    }
    match json.as_bytes().first() {
        Some(b'{') => {
            let mut parser = serde_json::Deserializer::from_str(json);
            let fields = unique_fields::<_, &RawValue>(&mut parser).map_err(source_error)?;
            let mut object = serde_json::Map::new();
            for (key, value) in fields {
                object.insert(key, decode_json(value.get(), depth + 1)?);
            }
            Ok(Value::Object(object))
        }
        Some(b'[') => {
            let items: Vec<&RawValue> = serde_json::from_str(json).map_err(source_error)?;
            items
                .into_iter()
                .map(|value| decode_json(value.get(), depth + 1))
                .collect::<Result<Vec<_>>>()
                .map(Value::Array)
        }
        _ => serde_json::from_str(json).map_err(source_error),
    }
}

fn source_error(error: serde_json::Error) -> String {
    format!(
        "invalid source JSON at line {}, column {}",
        error.line(),
        error.column()
    )
}

fn uncovered_numbers(
    value: &Value,
    path: &str,
    metrics: &BTreeMap<String, Metric>,
    uncovered: &mut Vec<String>,
) {
    match value {
        Value::Object(object) => {
            for (key, child) in object {
                let key = key.replace('~', "~0").replace('/', "~1");
                uncovered_numbers(child, &format!("{path}/{key}"), metrics, uncovered);
            }
        }
        Value::Array(array) => {
            for (index, child) in array.iter().enumerate() {
                uncovered_numbers(child, &format!("{path}/{index}"), metrics, uncovered);
            }
        }
        Value::Number(_) if !metrics.contains_key(path) => uncovered.push(path.into()),
        _ => {}
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CacheMapping {
    extract_version: String,
    mapping_version: String,
    mappings: Vec<Mapping>,
}

const CACHE_FILES: &[(&str, Endpoint)] = &[
    ("aa", Endpoint::ModelsFree),
    ("aa-text-to-image", Endpoint::TextToImage),
    ("aa-image-editing", Endpoint::ImageEditing),
    ("aa-text-to-video", Endpoint::TextToVideo),
    ("aa-image-to-video", Endpoint::ImageToVideo),
    ("aa-text-to-video-audio", Endpoint::TextToVideoAudio),
    ("aa-image-to-video-audio", Endpoint::ImageToVideoAudio),
    ("aa-text-to-speech", Endpoint::TextToSpeech),
    ("aa-speech-to-speech", Endpoint::SpeechToSpeech),
    ("aa-speech-to-text", Endpoint::SpeechToText),
    ("aa-music-instrumental", Endpoint::MusicInstrumental),
    ("aa-music-with-vocals", Endpoint::MusicWithVocals),
];

fn read_limited(reader: impl Read, remaining: &mut u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(*remaining + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > *remaining {
        return Err("total input exceeds 64 MiB".into());
    }
    *remaining -= bytes.len() as u64;
    Ok(bytes)
}

fn load_cache(directory: &Path, mapping: &Path) -> Result<Input> {
    let mut remaining = MAX_INPUT_BYTES;
    let file = std::fs::File::open(mapping).map_err(|_| "cannot open mapping file")?;
    let mapping: CacheMapping =
        serde_json::from_slice(&read_limited(file, &mut remaining)?).map_err(source_error)?;
    let mut sources = BTreeMap::new();
    for &(name, endpoint) in CACHE_FILES {
        let path = directory.join(format!("{name}.json"));
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound && name != "aa" => continue,
            Err(_) => return Err(format!("cannot open cache file {name}")),
        };
        let bytes = read_limited(file, &mut remaining)?;
        let response: Box<RawValue> = serde_json::from_slice(&bytes).map_err(source_error)?;
        #[derive(Deserialize)]
        struct FetchTime {
            fetched: Option<Number>,
        }
        let timing: FetchTime = serde_json::from_str(response.get()).map_err(source_error)?;
        sources.insert(
            name.to_owned(),
            Source {
                endpoint,
                captured_at: timing.fetched,
                response,
            },
        );
    }
    Ok(Input {
        schema_version: 1,
        extract_version: mapping.extract_version,
        mapping_version: mapping.mapping_version,
        sources,
        mappings: mapping.mappings,
    })
}

fn run() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let input = match args.as_slice() {
        [] => {
            let mut remaining = MAX_INPUT_BYTES;
            let bytes = read_limited(io::stdin(), &mut remaining)?;
            serde_json::from_slice(&bytes).map_err(source_error)?
        }
        [flag, directory, mapping] if flag == "--cache" => {
            load_cache(Path::new(directory), Path::new(mapping))?
        }
        _ => {
            return Err(
                "usage: artificial-analysis-import [--cache DIRECTORY MAPPING.json]".into(),
            );
        }
    };
    let output = import(&input)?;
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut stdout, &output).map_err(|error| error.to_string())?;
    stdout
        .write_all(b"\n")
        .and_then(|()| stdout.flush())
        .map_err(|error| error.to_string())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
