use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Deserialize;
use serde_json::Value;

use crate::feed::LOCATIONS_GEOJSON_FILE;
use crate::validation_context::thorough_mode_enabled;
use crate::{NoticeSeverity, ValidationNotice};

#[derive(Debug, Clone, Default)]
pub struct LocationsGeoJson {
    pub location_ids: HashSet<gtfs_guru_model::StringId>,
    pub bounds_by_id: HashMap<gtfs_guru_model::StringId, BoundingBox>,
    pub feature_index_by_id: HashMap<gtfs_guru_model::StringId, usize>,
    pub notices: Vec<ValidationNotice>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct GeoJsonFeatureCollection {
    #[serde(default, rename = "type")]
    pub collection_type: Option<String>,
    #[serde(default)]
    pub features: Option<Vec<GeoJsonFeature>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct GeoJsonFeature {
    #[serde(default)]
    pub id: Option<Value>,
    #[serde(default, rename = "type")]
    pub feature_type: Option<String>,
    #[serde(default)]
    pub properties: Option<Value>,
    #[serde(default)]
    pub geometry: Option<GeoJsonGeometry>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct GeoJsonGeometry {
    #[serde(default, rename = "type")]
    pub geometry_type: Option<String>,
    #[serde(default)]
    pub coordinates: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BoundingBox {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

impl BoundingBox {
    pub fn overlaps(&self, other: &BoundingBox) -> bool {
        !(self.max_x <= other.min_x
            || self.min_x >= other.max_x
            || self.max_y <= other.min_y
            || self.min_y >= other.max_y)
    }
}

impl LocationsGeoJson {
    pub(crate) fn new(
        collection: GeoJsonFeatureCollection,
        pool: &crate::string_pool::StringPool,
    ) -> Self {
        let mut location_ids = HashSet::new();
        let mut bounds_by_id = HashMap::new();
        let mut feature_index_by_id = HashMap::new();
        let mut notices = Vec::new();
        let mut seen_geometries = HashSet::new();
        for key in collection.extra.keys() {
            notices.push(geojson_unknown_element_notice(key));
        }

        match collection.collection_type.as_deref() {
            Some("FeatureCollection") => {}
            Some(value) => {
                notices.push(unsupported_geojson_type_notice(value));
                return Self {
                    location_ids,
                    bounds_by_id,
                    feature_index_by_id,
                    notices,
                };
            }
            None => {
                if thorough_mode_enabled() {
                    notices.push(missing_required_element_notice(None, "type", None));
                }
                return Self {
                    location_ids,
                    bounds_by_id,
                    feature_index_by_id,
                    notices,
                };
            }
        }

        if collection.features.is_none() {
            if thorough_mode_enabled() {
                notices.push(missing_required_element_notice(None, "features", None));
            }
            return Self {
                location_ids,
                bounds_by_id,
                feature_index_by_id,
                notices,
            };
        }

        let mut first_index_by_id: HashMap<gtfs_guru_model::StringId, usize> = HashMap::new();
        for (index, feature) in collection.features.unwrap().into_iter().enumerate() {
            if crate::is_cancelled() {
                break;
            }
            for key in feature.extra.keys() {
                notices.push(geojson_unknown_element_notice(key));
            }

            let feature_id = feature.id.and_then(value_to_id);
            let mut missing_required_fields = Vec::new();
            if feature_id
                .as_deref()
                .map(|id| id.trim().is_empty())
                .unwrap_or(true)
            {
                missing_required_fields.push("features.id");
            }
            let feature_type = feature.feature_type.as_deref();
            if feature_type.is_none() {
                missing_required_fields.push("features.type");
            } else if feature_type != Some("Feature") {
                notices.push(unsupported_feature_type_notice(
                    index,
                    feature_id.as_deref(),
                    feature_type.unwrap_or_default(),
                ));
            }
            if feature.properties.is_none() {
                missing_required_fields.push("features.properties");
            }

            let geometry = feature.geometry.as_ref();
            if geometry.is_none() {
                missing_required_fields.push("features.geometry");
            } else {
                for key in geometry
                    .and_then(|geo| Some(geo.extra.keys()))
                    .into_iter()
                    .flatten()
                {
                    notices.push(geojson_unknown_element_notice(key));
                }
                if geometry
                    .and_then(|geo| geo.geometry_type.as_deref())
                    .is_none()
                {
                    missing_required_fields.push("features.geometry.type");
                }
                if geometry.and_then(|geo| geo.coordinates.as_ref()).is_none() {
                    missing_required_fields.push("features.geometry.coordinates");
                }
            }

            if !missing_required_fields.is_empty() {
                if thorough_mode_enabled() {
                    for missing in missing_required_fields {
                        notices.push(missing_required_element_notice(
                            feature_id.as_deref(),
                            missing,
                            Some(index),
                        ));
                    }
                }
                continue;
            }

            let Some(feature_id_str) = feature_id else {
                continue;
            };
            let feature_id = pool.intern(&feature_id_str);

            if let Some(first_index) = first_index_by_id.get(&feature_id).copied() {
                notices.push(duplicate_geojson_key_notice(
                    &feature_id_str,
                    first_index,
                    index,
                ));
            } else {
                first_index_by_id.insert(feature_id, index);
                feature_index_by_id.insert(feature_id, index);
            }

            location_ids.insert(feature_id);
            if let Some(geometry) = geometry {
                let geometry_type = geometry.geometry_type.as_deref().unwrap_or("");
                match geometry_type {
                    "Polygon" => {
                        if let Some(coords) = geometry.coordinates.as_ref() {
                            let signature = coords.to_string();
                            if !seen_geometries.insert(signature.clone()) && thorough_mode_enabled()
                            {
                                notices.push(geojson_duplicated_element_notice(&signature));
                            }
                            match points_from_polygon(coords) {
                                Ok(points) => {
                                    check_points(
                                        &mut notices,
                                        feature_id_str.as_str(),
                                        index,
                                        &points,
                                    );
                                    if let Some(message) = invalid_ring_message(coords) {
                                        notices.push(invalid_geometry_notice(
                                            feature_id_str.as_str(),
                                            index,
                                            geometry_type,
                                            message.into(),
                                        ));
                                    }
                                    if let Some(bounds) = bounds_from_points(points) {
                                        bounds_by_id.entry(feature_id).or_insert(bounds);
                                    }
                                }
                                Err(message) => notices.push(invalid_geometry_notice(
                                    feature_id_str.as_str(),
                                    index,
                                    geometry_type,
                                    message,
                                )),
                            }
                        }
                    }
                    "MultiPolygon" => {
                        if let Some(coords) = geometry.coordinates.as_ref() {
                            let signature = coords.to_string();
                            if !seen_geometries.insert(signature.clone()) && thorough_mode_enabled()
                            {
                                notices.push(geojson_duplicated_element_notice(&signature));
                            }
                            // The canonical validator reports no invalid ring of a
                            // MultiPolygon, so its rings are not checked here.
                            match points_from_multipolygon(coords) {
                                Ok(points) => {
                                    check_points(
                                        &mut notices,
                                        feature_id_str.as_str(),
                                        index,
                                        &points,
                                    );
                                    if let Some(bounds) = bounds_from_points(points) {
                                        bounds_by_id.entry(feature_id).or_insert(bounds);
                                    }
                                }
                                Err(message) => notices.push(invalid_geometry_notice(
                                    feature_id_str.as_str(),
                                    index,
                                    geometry_type,
                                    message,
                                )),
                            }
                        }
                    }
                    other => {
                        if thorough_mode_enabled() {
                            notices.push(unsupported_geometry_type_notice(
                                index,
                                feature_id_str.as_str(),
                                other,
                            ));
                        }
                    }
                }
            }
        }
        Self {
            location_ids,
            bounds_by_id,
            feature_index_by_id,
            notices,
        }
    }
}

impl LocationsGeoJson {
    pub(crate) fn from_parse_error(error: &serde_json::Error) -> Self {
        if error.is_eof() && error.line() == 1 && error.column() == 0 {
            Self::malformed_json("Expected a JSON object at the root")
        } else {
            Self::malformed_json(error.to_string())
        }
    }

    pub fn malformed_json(message: impl Into<String>) -> Self {
        let mut notice = ValidationNotice::new(
            "malformed_json",
            NoticeSeverity::Error,
            "malformed JSON file",
        );
        notice.insert_context_field("filename", LOCATIONS_GEOJSON_FILE);
        notice.insert_context_field("message", message.into());
        notice.field_order = vec!["filename".into(), "message".into()];
        Self {
            location_ids: HashSet::new(),
            bounds_by_id: HashMap::new(),
            feature_index_by_id: HashMap::new(),
            notices: vec![notice],
        }
    }

    pub fn has_fatal_errors(&self) -> bool {
        self.notices
            .iter()
            .any(|notice| match notice.code.as_str() {
                "malformed_json" | "unsupported_geo_json_type" => true,
                "missing_required_element" => {
                    let missing = notice
                        .context
                        .get("missingElement")
                        .and_then(|value| value.as_str());
                    let feature_index = notice.context.get("featureIndex");
                    missing == Some("type") && feature_index.map_or(false, |value| value.is_null())
                }
                _ => false,
            })
    }
}

fn value_to_id(value: Value) -> Option<String> {
    match value {
        Value::String(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Value::Number(value) => Some(value.to_string()),
        _ => None,
    }
}

fn bounds_from_points(points: Vec<(f64, f64)>) -> Option<BoundingBox> {
    let mut iter = points.into_iter();
    let (first_x, first_y) = iter.next()?;
    let mut min_x = first_x;
    let mut max_x = first_x;
    let mut min_y = first_y;
    let mut max_y = first_y;
    for (x, y) in iter {
        if x < min_x {
            min_x = x;
        }
        if x > max_x {
            max_x = x;
        }
        if y < min_y {
            min_y = y;
        }
        if y > max_y {
            max_y = y;
        }
    }
    Some(BoundingBox {
        min_x,
        min_y,
        max_x,
        max_y,
    })
}

fn points_from_polygon(coords: &Value) -> Result<Vec<(f64, f64)>, String> {
    let rings = coords
        .as_array()
        .ok_or_else(|| String::from("polygon coordinates must be an array"))?;
    let mut points = Vec::new();
    for ring in rings {
        let ring_points = ring
            .as_array()
            .ok_or_else(|| String::from("polygon ring must be an array"))?;
        for point in ring_points {
            let coords = point
                .as_array()
                .ok_or_else(|| String::from("polygon point must be an array"))?;
            if coords.len() < 2 {
                return Err(String::from("polygon point must have two coordinates"));
            }
            let lon = coords[0]
                .as_f64()
                .ok_or_else(|| String::from("longitude must be a number"))?;
            let lat = coords[1]
                .as_f64()
                .ok_or_else(|| String::from("latitude must be a number"))?;
            points.push((lon, lat));
        }
    }
    Ok(points)
}

fn points_from_multipolygon(coords: &Value) -> Result<Vec<(f64, f64)>, String> {
    let polygons = coords
        .as_array()
        .ok_or_else(|| String::from("multipolygon coordinates must be an array"))?;
    let mut points = Vec::new();
    for polygon in polygons {
        let polygon_points = points_from_polygon(polygon)?;
        points.extend(polygon_points);
    }
    Ok(points)
}

fn check_points(
    notices: &mut Vec<ValidationNotice>,
    feature_id: &str,
    feature_index: usize,
    points: &[(f64, f64)],
) {
    for (lon, lat) in points {
        if crate::validation_context::thorough_mode_enabled()
            && lat.abs() <= 1.0
            && lon.abs() <= 1.0
        {
            notices.push(point_near_origin_notice(
                feature_id,
                *lat,
                *lon,
                feature_index,
            ));
        }
        if lat.abs() >= 89.0 {
            notices.push(point_near_pole_notice(
                feature_id,
                *lat,
                *lon,
                feature_index,
            ));
        }
    }
}

/// What is wrong with the rings of a polygon, the outer one and the inner ones.
/// Like the canonical validator, this gives one message per polygon and looks for
/// crossing edges last.
fn invalid_ring_message(polygon: &Value) -> Option<&'static str> {
    let rings: Vec<Vec<(f64, f64)>> = polygon
        .as_array()?
        .iter()
        .filter_map(Value::as_array)
        .map(|ring| ring.iter().filter_map(point_from_value).collect())
        .collect();
    // An empty ring is fine. Points that repeat the one before do not count.
    let has_too_few_points = |ring: &Vec<(f64, f64)>| {
        !ring.is_empty() && ring.windows(2).filter(|edge| edge[0] != edge[1]).count() < 3
    };
    if rings.iter().any(|ring| ring.first() != ring.last()) {
        Some("polygon ring is not closed")
    } else if rings.iter().any(has_too_few_points) {
        Some("polygon ring has too few points")
    } else if rings.iter().any(|ring| crate::ring::crosses_itself(ring)) {
        Some("polygon ring is self-intersecting")
    } else {
        None
    }
}

fn point_from_value(point: &Value) -> Option<(f64, f64)> {
    let coords = point.as_array()?;
    Some((coords.first()?.as_f64()?, coords.get(1)?.as_f64()?))
}

fn geojson_unknown_element_notice(unknown: &str) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "geo_json_unknown_element",
        NoticeSeverity::Info,
        "unknown element in geojson file",
    );
    notice.insert_context_field("filename", LOCATIONS_GEOJSON_FILE);
    notice.insert_context_field("unknownElement", unknown);
    notice.field_order = vec!["filename".into(), "unknownElement".into()];
    notice
}

fn geojson_duplicated_element_notice(duplicated: &str) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "geo_json_duplicated_element",
        NoticeSeverity::Error,
        "duplicated element in geojson file",
    );
    notice.insert_context_field("duplicatedElement", duplicated);
    notice.insert_context_field("filename", LOCATIONS_GEOJSON_FILE);
    notice.field_order = vec!["duplicatedElement".into(), "filename".into()];
    notice
}

fn unsupported_geojson_type_notice(value: &str) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "unsupported_geo_json_type",
        NoticeSeverity::Error,
        "unsupported GeoJSON type",
    );
    notice.insert_context_field("geoJsonType", value);
    notice.insert_context_field(
        "message",
        format!(
            "Unsupported GeoJSON type: {}. Use 'FeatureCollection' instead.",
            value
        ),
    );
    notice.field_order = vec!["geoJsonType".into(), "message".into()];
    notice
}

fn missing_required_element_notice(
    feature_id: Option<&str>,
    missing: &str,
    feature_index: Option<usize>,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "missing_required_element",
        NoticeSeverity::Error,
        "missing required element",
    );
    notice.insert_context_field("featureIndex", feature_index);
    notice.insert_context_field("featureId", feature_id);
    notice.insert_context_field("missingElement", missing);
    notice.field_order = vec![
        "featureId".into(),
        "featureIndex".into(),
        "missingElement".into(),
    ];
    notice
}

fn unsupported_feature_type_notice(
    feature_index: usize,
    feature_id: Option<&str>,
    feature_type: &str,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "unsupported_feature_type",
        NoticeSeverity::Error,
        "unsupported feature type",
    );
    notice.insert_context_field("featureIndex", feature_index);
    notice.insert_context_field("featureId", feature_id);
    notice.insert_context_field("featureType", feature_type);
    notice.field_order = vec![
        "featureId".into(),
        "featureIndex".into(),
        "featureType".into(),
    ];
    notice
}

fn unsupported_geometry_type_notice(
    feature_index: usize,
    feature_id: &str,
    geometry_type: &str,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "unsupported_geometry_type",
        NoticeSeverity::Error,
        "unsupported geometry type",
    );
    notice.insert_context_field("featureIndex", feature_index);
    notice.insert_context_field("featureId", feature_id);
    notice.insert_context_field("geometryType", geometry_type);
    notice.field_order = vec![
        "featureId".into(),
        "featureIndex".into(),
        "geometryType".into(),
    ];
    notice
}

fn duplicate_geojson_key_notice(
    feature_id: &str,
    first_index: usize,
    second_index: usize,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "duplicate_geo_json_key",
        NoticeSeverity::Error,
        "duplicate geojson key",
    );
    notice.insert_context_field("featureId", feature_id);
    notice.insert_context_field("firstIndex", first_index);
    notice.insert_context_field("secondIndex", second_index);
    notice.field_order = vec![
        "featureId".into(),
        "firstIndex".into(),
        "secondIndex".into(),
    ];
    notice
}

fn invalid_geometry_notice(
    feature_id: &str,
    feature_index: usize,
    geometry_type: &str,
    message: String,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "invalid_geometry",
        NoticeSeverity::Error,
        "invalid geometry",
    );
    notice.insert_context_field("featureId", feature_id);
    notice.insert_context_field("featureIndex", feature_index);
    notice.insert_context_field("geometryType", geometry_type);
    notice.insert_context_field("message", message);
    notice.field_order = vec![
        "featureId".into(),
        "featureIndex".into(),
        "geometryType".into(),
        "message".into(),
    ];
    notice
}

fn point_near_origin_notice(
    feature_id: &str,
    lat: f64,
    lon: f64,
    feature_index: usize,
) -> ValidationNotice {
    let mut notice = ValidationNotice::new(
        "point_near_origin",
        NoticeSeverity::Error,
        "point near origin",
    );
    notice.insert_context_field("filename", LOCATIONS_GEOJSON_FILE);
    notice.insert_context_field("csvRowNumber", Value::Null);
    notice.insert_context_field("featureIndex", feature_index);
    notice.insert_context_field("entityId", feature_id);
    notice.insert_context_field("latFieldName", Value::Null);
    notice.insert_context_field("latFieldValue", lat);
    notice.insert_context_field("lonFieldName", Value::Null);
    notice.insert_context_field("lonFieldValue", lon);
    notice.field_order = vec![
        "csvRowNumber".into(),
        "entityId".into(),
        "featureIndex".into(),
        "filename".into(),
        "latFieldName".into(),
        "latFieldValue".into(),
        "lonFieldName".into(),
        "lonFieldValue".into(),
    ];
    notice
}

fn point_near_pole_notice(
    feature_id: &str,
    lat: f64,
    lon: f64,
    feature_index: usize,
) -> ValidationNotice {
    let mut notice =
        ValidationNotice::new("point_near_pole", NoticeSeverity::Error, "point near pole");
    notice.insert_context_field("filename", LOCATIONS_GEOJSON_FILE);
    notice.insert_context_field("csvRowNumber", Value::Null);
    notice.insert_context_field("featureIndex", feature_index);
    notice.insert_context_field("entityId", feature_id);
    notice.insert_context_field("latFieldName", Value::Null);
    notice.insert_context_field("latFieldValue", lat);
    notice.insert_context_field("lonFieldName", Value::Null);
    notice.insert_context_field("lonFieldValue", lon);
    notice.field_order = vec![
        "csvRowNumber".into(),
        "entityId".into(),
        "featureIndex".into(),
        "filename".into(),
        "latFieldName".into(),
        "latFieldValue".into(),
        "lonFieldName".into(),
        "lonFieldValue".into(),
    ];
    notice
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_elements_have_stable_order_at_every_level() {
        let data = r#"{"type":"FeatureCollection","z":0,"a":0,"features":[{"type":"Feature","id":"x","properties":{},"z":0,"a":0,"geometry":{"type":"Point","coordinates":[0,0],"z":0,"a":0}}]}"#;
        let collection: GeoJsonFeatureCollection = serde_json::from_str(data).unwrap();
        let locations = LocationsGeoJson::new(collection, &crate::StringPool::default());
        let fields: Vec<_> = locations
            .notices
            .iter()
            .filter(|n| n.code == "geo_json_unknown_element")
            .map(|n| n.context["unknownElement"].as_str().unwrap())
            .collect();
        assert_eq!(fields, ["a", "z", "a", "z", "a", "z"]);
    }

    fn invalid_geometry_messages(geometry_type: &str, coordinates: Value) -> Vec<String> {
        let collection = serde_json::json!({
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "id": "zone",
                "properties": {},
                "geometry": {"type": geometry_type, "coordinates": coordinates},
            }],
        });
        let collection = serde_json::from_value(collection).expect("feature collection");
        LocationsGeoJson::new(collection, &crate::StringPool::default())
            .notices
            .iter()
            .filter(|notice| notice.code == "invalid_geometry")
            .map(|notice| notice.context["message"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn checks_every_ring_of_a_polygon() {
        let outer = serde_json::json!([[0, 0], [9, 0], [9, 9], [0, 9], [0, 0]]);
        let inner = serde_json::json!([[2, 2], [4, 2], [4, 4], [2, 4], [2, 2]]);
        let crossing = serde_json::json!([[2, 2], [4, 4], [4, 2], [2, 4], [2, 2]]);
        let open = serde_json::json!([[5, 5], [7, 5], [7, 7], [5, 7]]);
        let point = serde_json::json!([[5, 5]]);
        let line = serde_json::json!([[5, 5], [7, 5], [7, 5], [5, 5]]);
        let triangle = serde_json::json!([[5, 5], [7, 5], [7, 7], [5, 5]]);
        let empty = serde_json::json!([]);

        for (rings, expected) in [
            (vec![&outer], None),
            (vec![&outer, &inner], None),
            (vec![&crossing], Some("polygon ring is self-intersecting")),
            (
                vec![&outer, &inner, &crossing],
                Some("polygon ring is self-intersecting"),
            ),
            (vec![&outer, &triangle, &empty], None),
            (vec![&point], Some("polygon ring has too few points")),
            (vec![&outer, &line], Some("polygon ring has too few points")),
            (vec![&open], Some("polygon ring is not closed")),
            (vec![&outer, &open], Some("polygon ring is not closed")),
            // One notice per polygon, whatever else is wrong with it.
            (
                vec![&crossing, &crossing],
                Some("polygon ring is self-intersecting"),
            ),
            (vec![&crossing, &open], Some("polygon ring is not closed")),
        ] {
            let messages = invalid_geometry_messages("Polygon", serde_json::json!(rings));
            assert_eq!(messages, Vec::from_iter(expected), "{rings:?}");
            let messages = invalid_geometry_messages("MultiPolygon", serde_json::json!([rings]));
            assert!(messages.is_empty(), "{rings:?}");
        }
    }

    #[test]
    fn collects_location_ids_from_feature_collection() {
        let json = r#"{
            "type": "FeatureCollection",
            "features": [
                {
                    "id": "L1",
                    "type": "Feature",
                    "geometry": {
                        "type": "Polygon",
                        "coordinates": [[[0,0],[2,0],[2,2],[0,2],[0,0]]]
                    },
                    "properties": {"location_id": "L2"}
                },
                {
                    "id": 42,
                    "type": "Feature",
                    "geometry": {
                        "type": "Polygon",
                        "coordinates": [[[3,3],[4,3],[4,4],[3,4],[3,3]]]
                    },
                    "properties": {}
                },
                {
                    "type": "Feature",
                    "geometry": {
                        "type": "Polygon",
                        "coordinates": [[[5,5],[6,5],[6,6],[5,6],[5,5]]]
                    },
                    "properties": {"location_id": "  "}
                }
            ]
        }"#;

        let collection: GeoJsonFeatureCollection = serde_json::from_str(json).expect("parse");
        let pool = crate::string_pool::StringPool::default();
        let locations = LocationsGeoJson::new(collection, &pool);

        assert!(locations.location_ids.contains(&pool.intern("L1")));
        assert!(locations.location_ids.contains(&pool.intern("42")));
        assert!(!locations.location_ids.contains(&pool.intern("L2")));
        assert_eq!(locations.location_ids.len(), 2);
        assert!(locations.bounds_by_id.contains_key(&pool.intern("42")));
    }

    #[test]
    fn repeated_multipolygon_is_only_a_duplicate_in_thorough_mode() {
        let json = r#"{
            "type": "FeatureCollection",
            "features": [
                {
                    "id": "A",
                    "type": "Feature",
                    "geometry": {
                        "type": "MultiPolygon",
                        "coordinates": [[[[0,0],[2,0],[2,2],[0,2],[0,0]]]]
                    },
                    "properties": {}
                },
                {
                    "id": "B",
                    "type": "Feature",
                    "geometry": {
                        "type": "MultiPolygon",
                        "coordinates": [[[[0,0],[2,0],[2,2],[0,2],[0,0]]]]
                    },
                    "properties": {}
                }
            ]
        }"#;
        let count = || {
            let collection: GeoJsonFeatureCollection = serde_json::from_str(json).expect("parse");
            let pool = crate::string_pool::StringPool::default();
            LocationsGeoJson::new(collection, &pool)
                .notices
                .iter()
                .filter(|notice| notice.code == "geo_json_duplicated_element")
                .count()
        };

        assert_eq!(count(), 0, "default mode follows the canonical validator");
        let _thorough = crate::validation_context::set_thorough_mode_enabled(true);
        assert_eq!(count(), 1, "thorough mode keeps the geometry check");
    }
}
