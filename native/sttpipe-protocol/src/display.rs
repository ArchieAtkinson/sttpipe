use serde_json::Value;

/// Published display primitives supported by the overlay.
#[derive(Debug, Clone, PartialEq)]
pub enum DisplayPrimitive {
    Text(String),
    Value(Value),
    Badge(String),
    Meter(f64),
    Light(bool),
}

impl DisplayPrimitive {
    pub fn parse(value: &Value) -> Result<Self, String> {
        let Some(object) = value.as_object() else {
            return Err("display item must be an object".to_string());
        };
        let Some(kind) = object.get("type").and_then(Value::as_str) else {
            return Err("display item field 'type' must be a string".to_string());
        };
        let reject_extra = |allowed: &[&str]| -> Result<(), String> {
            for key in object.keys() {
                if key != "type" && !allowed.contains(&key.as_str()) {
                    return Err(format!(
                        "display item type '{kind}' does not accept field '{key}'"
                    ));
                }
            }
            Ok(())
        };
        match kind {
            "text" | "badge" => {
                reject_extra(&["text"])?;
                let text = match object.get("text") {
                    Some(Value::String(text)) => text.clone(),
                    _ => return Err("display item field 'text' must be a string".to_string()),
                };
                if kind == "text" {
                    Ok(Self::Text(text))
                } else {
                    Ok(Self::Badge(text))
                }
            }
            "value" => {
                reject_extra(&["value"])?;
                let value =
                    match object.get("value") {
                        Some(value @ (Value::String(_) | Value::Number(_) | Value::Bool(_))) => {
                            value.clone()
                        }
                        _ => return Err(
                            "display value item field 'value' must be a string, number or boolean"
                                .to_string(),
                        ),
                    };
                Ok(Self::Value(value))
            }
            "meter" => {
                reject_extra(&["value"])?;
                let value = match object.get("value") {
                    Some(Value::Number(number)) => number.as_f64(),
                    _ => None,
                };
                let Some(value) =
                    value.filter(|value| value.is_finite() && (0.0..=1.0).contains(value))
                else {
                    return Err(
                        "display meter item field 'value' must be a number between 0 and 1"
                            .to_string(),
                    );
                };
                Ok(Self::Meter(value))
            }
            "light" => {
                reject_extra(&["on"])?;
                match object.get("on") {
                    Some(Value::Bool(on)) => Ok(Self::Light(*on)),
                    _ => Err("display light item field 'on' must be a boolean".to_string()),
                }
            }
            other => Err(format!("unknown display item type: {other}")),
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Self::Text(text) => serde_json::json!({"type": "text", "text": text}),
            Self::Value(value) => serde_json::json!({"type": "value", "value": value}),
            Self::Badge(text) => serde_json::json!({"type": "badge", "text": text}),
            Self::Meter(value) => serde_json::json!({"type": "meter", "value": value}),
            Self::Light(on) => serde_json::json!({"type": "light", "on": on}),
        }
    }
}
