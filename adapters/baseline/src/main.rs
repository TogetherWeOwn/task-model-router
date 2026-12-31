mod json;
mod ratio;

use ratio::Ratio;

use json::Value;
use std::{collections::BTreeMap, io, process::ExitCode};

type Object = BTreeMap<String, Value>;
type Result<T> = std::result::Result<T, String>;

fn object(value: &Value) -> Result<&Object> {
    match value {
        Value::Object(map) => Ok(map),
        _ => Err("expected object".into()),
    }
}

fn field<'a>(map: &'a Object, key: &str) -> Result<&'a Value> {
    map.get(key).ok_or_else(|| format!("missing {key}"))
}

fn string<'a>(map: &'a Object, key: &str) -> Result<&'a str> {
    match field(map, key)? {
        Value::String(s) if !s.trim().is_empty() => Ok(s),
        _ => Err(format!("expected nonempty string for {key}")),
    }
}

fn token(s: &str) -> Result<()> {
    if s.is_empty()
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    {
        return Err(format!("invalid v1 token {s:?}"));
    }
    Ok(())
}

fn seconds(value: &Value) -> Result<u64> {
    if let Value::Number(s) = value
        && let Ok(n) = s.parse()
    {
        return Ok(n);
    }
    Err("expected unsigned integer seconds".into())
}

fn observed_at(map: &Object, default: Option<u64>) -> Result<Option<u64>> {
    match map.get("observed_at") {
        None => Ok(default),
        Some(Value::Null) => Ok(None),
        Some(v) => seconds(v).map(Some),
    }
}

fn number(map: &Object, key: &str) -> Result<Ratio> {
    match field(map, key)? {
        Value::Number(s) => Ratio::parse(s).map_err(|e| format!("{key}: {e}")),
        _ => Err(format!("expected number for {key}")),
    }
}

fn collect(value: &Value, path: &str, values: &mut BTreeMap<String, String>) {
    match value {
        Value::Object(fields) => {
            for (key, child) in fields {
                let key = key.replace('~', "~0").replace('/', "~1");
                collect(child, &format!("{path}/{key}"), values);
            }
        }
        Value::Array(items) => {
            for (i, child) in items.iter().enumerate() {
                collect(child, &format!("{path}/{i}"), values);
            }
        }
        Value::Number(raw) => {
            values.insert(path.into(), raw.clone());
        }
        _ => {}
    }
}

struct Metric {
    value: String,
    unit: Option<String>,
    observed_at: Option<u64>,
}

impl Metric {
    fn output(self) -> Value {
        let mut fields = Object::from([("value".into(), Value::Number(self.value))]);
        if let Some(unit) = self.unit {
            fields.insert("unit".into(), Value::String(unit));
        }
        if let Some(time) = self.observed_at {
            fields.insert("observed_at".into(), Value::Number(time.to_string()));
        }
        Value::Object(fields)
    }
}

fn metrics(input: &Object) -> Result<BTreeMap<String, Metric>> {
    let record = field(input, "record")?;
    object(record)?;
    let mut values = BTreeMap::new();
    collect(record, "", &mut values);
    let default = observed_at(input, None)?;
    let metadata = object(field(input, "metadata")?)?;
    let mut metrics = BTreeMap::new();
    for (path, value) in values {
        let mut metric = Metric {
            value,
            unit: None,
            observed_at: default,
        };
        if let Some(meta) = metadata.get(&path) {
            let meta = object(meta)?;
            if meta
                .keys()
                .any(|k| !matches!(k.as_str(), "unit" | "observed_at"))
            {
                return Err(format!("unknown metadata field for {path}"));
            }
            if meta.contains_key("unit") {
                metric.unit = Some(string(meta, "unit")?.into());
            }
            metric.observed_at = observed_at(meta, default)?;
        }
        metrics.insert(path, metric);
    }
    Ok(metrics)
}

struct Rule<'a> {
    unit: &'a str,
    weight: Ratio,
    min: Ratio,
    span: Ratio,
    lower: bool,
}

impl<'a> Rule<'a> {
    fn parse(value: &'a Value) -> Result<Self> {
        let map = object(value)?;
        let unit = string(map, "unit")?;
        let weight = number(map, "weight")?;
        let min = number(map, "min")?;
        let max = number(map, "max")?;
        let lower = match string(map, "direction")? {
            "higher" => false,
            "lower" => true,
            _ => return Err("direction must be higher or lower".into()),
        };
        let span = max.sub(min)?;
        if map.len() != 5 || !weight.positive() || !span.positive() {
            return Err(
                "expected five rule fields, positive weight and increasing finite bounds".into(),
            );
        }
        Ok(Self {
            unit,
            weight,
            min,
            span,
            lower,
        })
    }

    fn normalized(&self, raw: &str) -> Result<Ratio> {
        let offset = Ratio::parse(raw)?.sub(self.min)?;
        let fraction = if !offset.positive() {
            Ratio::ZERO
        } else if !self.span.sub(offset)?.positive() {
            Ratio::ONE
        } else {
            offset.div(self.span)?
        };
        if self.lower {
            Ratio::ONE.sub(fraction)
        } else {
            Ok(fraction)
        }
    }
}

fn evidence(
    task: &str,
    policy: &Object,
    metrics: &BTreeMap<String, Metric>,
    now: u64,
) -> Result<Value> {
    token(task)?;
    let age = seconds(field(policy, "max_evidence_age_seconds")?)?;
    let weights = object(field(policy, "weights")?)?;
    if policy.len() != 2 || weights.is_empty() {
        return Err("expected an age limit and nonempty weights".into());
    }
    let mut total = Ratio::ZERO;
    let mut sum = Ratio::ZERO;
    let mut oldest = Some(now);
    for (path, config) in weights {
        if !path.starts_with('/') {
            return Err(format!("expected metric pointer {path:?}"));
        }
        let rule = Rule::parse(config).map_err(|e| format!("{path}: {e}"))?;
        total = total.add(rule.weight)?;
        if let Some(metric) = metrics.get(path)
            && metric.unit.as_deref() == Some(rule.unit)
            && let Some(time) = metric.observed_at
            && now.checked_sub(time).is_some_and(|elapsed| elapsed <= age)
        {
            let score = rule
                .normalized(&metric.value)
                .map_err(|e| format!("{path}: {e}"))?;
            sum = sum.add(rule.weight.mul(score)?)?;
            oldest = oldest.map(|t| t.min(time));
        } else {
            oldest = None;
        }
    }
    let fields = match oldest {
        None => Object::from([("state".into(), Value::String("missing".into()))]),
        Some(time) => Object::from([
            ("state".into(), Value::String("observed".into())),
            ("source".into(), Value::String(task.into())),
            ("observed_at".into(), Value::Number(time.to_string())),
            (
                "quality".into(),
                Value::Number(sum.div(total)?.quality()?.to_string()),
            ),
        ]),
    };
    Ok(Value::Object(fields))
}

fn adapt(value: Value) -> Result<Value> {
    let Value::Object(mut output) = value else {
        return Err("expected input object".into());
    };
    let input = &output;
    for key in input.keys() {
        if !matches!(
            key.as_str(),
            "model"
                | "effort"
                | "provenance"
                | "timestamp"
                | "observed_at"
                | "record"
                | "metadata"
                | "tasks"
        ) {
            return Err(format!("unknown input field {key}"));
        }
    }
    token(string(input, "model")?)?;
    if !matches!(string(input, "effort")?, "low" | "medium" | "high") {
        return Err("invalid effort".into());
    }
    let provenance = object(field(input, "provenance")?)?;
    string(provenance, "provider")?;
    string(provenance, "record_id")?;
    let now = seconds(field(input, "timestamp")?)?;
    let metrics = metrics(input)?;
    let tasks = object(field(input, "tasks")?)?;
    if tasks.is_empty() {
        return Err("expected at least one task".into());
    }
    let mut results = Object::new();
    for (task, policy) in tasks {
        let result =
            evidence(task, object(policy)?, &metrics, now).map_err(|e| format!("{task}: {e}"))?;
        results.insert(task.clone(), result);
    }
    output.insert(
        "metrics".into(),
        Value::Object(
            metrics
                .into_iter()
                .map(|(path, m)| (path, m.output()))
                .collect(),
        ),
    );
    output.insert("evidence".into(), Value::Object(results));
    output.insert("evidence_version".into(), Value::Number("1".into()));
    Ok(Value::Object(output))
}

fn main() -> ExitCode {
    let input = io::read_to_string(io::stdin()).map_err(|e| e.to_string());
    match input.and_then(|s| json::parse(&s)).and_then(adapt) {
        Ok(result) => {
            println!("{result}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("baseline: {error}");
            ExitCode::FAILURE
        }
    }
}
