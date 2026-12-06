use std::io::Read;

use anyhow::{bail, ensure, Context};
use prost_reflect::{
    DescriptorPool, DynamicMessage, FieldDescriptor, Kind, MessageDescriptor, ReflectMessage,
    SerializeOptions, Value,
};
use serde_json::Value as JsonValue;

const DESCRIPTORS: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/gtfs-realtime-descriptors.bin"));

/// Read a protobuf field or message at a dot-separated path with zero-based indices.
/// An unset singular field is returned as JSON null.
pub fn inspect(reader: impl Read, path: &str) -> anyhow::Result<JsonValue> {
    let bytes = super::read_snapshot(reader)?;
    let mut current = RecordInspector::decode(&bytes)?.0;

    let mut segments = path.split('.');
    let mut segment = segments.next().unwrap_or_default();
    loop {
        let (name, index) = parse_segment(segment)?;
        let field = current
            .descriptor()
            .get_field_by_name(name)
            .with_context(|| format!("unknown protobuf field `{name}` in path `{path}`"))?;
        let mut value = current.take_field(&field);
        if let Some(index) = index {
            ensure!(field.is_list(), "field `{name}` is not repeated");
            let items = match value {
                Some(Value::List(items)) => items,
                _ => Vec::new(),
            };
            let len = items.len();
            value = Some(items.into_iter().nth(index).with_context(|| {
                format!("index {index} is out of bounds for `{name}` ({len} entries)")
            })?);
        }

        let Some(next) = segments.next() else {
            return render_field(&field, value, index.is_some());
        };
        ensure!(
            !field.is_list() || index.is_some(),
            "repeated field `{name}` requires an index before selecting a child field"
        );
        let Kind::Message(child) = field.kind() else {
            bail!("field `{name}` has no child fields");
        };
        current = match value {
            Some(Value::Message(message)) => message,
            None => DynamicMessage::new(child),
            _ => bail!("field `{name}` has no child fields"),
        };
        segment = next;
    }
}

fn feed_descriptor() -> anyhow::Result<MessageDescriptor> {
    let descriptors = DescriptorPool::decode(DESCRIPTORS).context("load GTFS-Realtime schema")?;
    descriptors
        .get_message_by_name("transit_realtime.FeedMessage")
        .context("FeedMessage descriptor is missing")
}

/// Read excerpts from the same decoded snapshot that produced the validation notices.
pub struct RecordInspector(DynamicMessage);

impl RecordInspector {
    pub(crate) fn decode(bytes: &[u8]) -> anyhow::Result<Self> {
        Ok(Self(
            DynamicMessage::decode(feed_descriptor()?, bytes)
                .context("decode GTFS-Realtime FeedMessage")?,
        ))
    }

    /// Show the closest record, including both events for stop-time findings.
    /// Omit unrelated repeated collections, which may contain the rest of a trip.
    pub fn record(&self, path: &str) -> Option<JsonValue> {
        let mut current = &self.0;
        let mut stop_record = None;
        for segment in path.split('.') {
            let (name, index) = parse_segment(segment).ok()?;
            let descriptor = current.descriptor().get_field_by_name(name)?;
            let value = current
                .fields()
                .find(|(f, _)| f == &descriptor)
                .map(|(_, v)| v);
            let value = match index {
                Some(index) => value?.as_list()?.get(index),
                None => value,
            };
            if let Some(child) = value.and_then(Value::as_message) {
                current = child;
                if name == "stop_time_update" && index.is_some() {
                    stop_record = Some(child);
                }
            } else {
                let mut record = record_json(stop_record.unwrap_or(current))?;
                if value.is_none() && stop_record.is_none() {
                    record[name] = if descriptor.is_list() {
                        JsonValue::Array(vec![])
                    } else {
                        JsonValue::Null
                    };
                }
                return Some(record);
            }
        }
        record_json(stop_record.unwrap_or(current))
    }
}

fn record_json(message: &DynamicMessage) -> Option<JsonValue> {
    let mut record = serde_json::Map::new();
    for (field, value) in message.fields() {
        if field.is_list() || field.is_map() {
            continue;
        }
        let json = if let Value::Message(child) = value {
            record_json(child)?
        } else {
            render_field(&field, Some(value.clone()), false).ok()?
        };
        record.insert(field.name().into(), json);
    }
    Some(JsonValue::Object(record))
}

fn parse_segment(segment: &str) -> anyhow::Result<(&str, Option<usize>)> {
    let (name, index) = match segment.split_once('[') {
        Some((name, suffix)) => {
            let index = suffix
                .strip_suffix(']')
                .filter(|value| !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
                .with_context(|| format!("invalid index in path segment `{segment}`"))?
                .parse()
                .with_context(|| format!("invalid index in path segment `{segment}`"))?;
            (name, Some(index))
        }
        None => (segment, None),
    };
    ensure!(
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        "invalid protobuf field in path segment `{segment}`"
    );
    Ok((name, index))
}

fn render_field(
    field: &FieldDescriptor,
    value: Option<Value>,
    indexed: bool,
) -> anyhow::Result<JsonValue> {
    let Some(value) = value else {
        return Ok(if field.is_list() {
            JsonValue::Array(Vec::new())
        } else {
            JsonValue::Null
        });
    };

    // Let the descriptor serialize the selection with the same JSON types as its parent.
    let mut selected = DynamicMessage::new(field.parent_message().clone());
    selected.set_field(
        field,
        if indexed {
            Value::List(vec![value])
        } else {
            value
        },
    );
    let options = SerializeOptions::new().use_proto_field_name(true);
    let mut json = selected.serialize_with_options(serde_json::value::Serializer, &options)?;
    let field_json = json
        .get_mut(field.name())
        .context("serialize protobuf field")?;
    if indexed {
        Ok(field_json
            .get_mut(0)
            .context("serialize protobuf list item")?
            .take())
    } else {
        Ok(field_json.take())
    }
}
