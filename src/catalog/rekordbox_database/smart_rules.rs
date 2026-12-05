use roxmltree::{Document, Node};

use crate::{
    MusicalKey, SmartCondition, SmartField, SmartMatchMode, SmartOperator, SmartPlaylistRules,
    TrackColor,
};

/// The XML property and operator codes follow rbox-masterdb's native SmartList format.
pub(super) fn translate(
    xml: Option<&str>,
    has_date: bool,
) -> (Option<usize>, Result<SmartPlaylistRules, String>) {
    let Some(xml) = xml.filter(|value| !value.trim().is_empty()) else {
        return (None, Err("The database has no rule document".into()));
    };
    let Ok(document) = Document::parse(xml) else {
        return (None, Err("The rule document is invalid XML".into()));
    };
    let root = document.root_element();
    if !root.has_tag_name("NODE") {
        return (
            None,
            Err("The rule document has an unsupported root element".into()),
        );
    }
    let count = root
        .children()
        .filter(|node| node.has_tag_name("CONDITION"))
        .count();
    (Some(count), translate_node(root, has_date))
}

fn translate_node(root: Node<'_, '_>, has_date: bool) -> Result<SmartPlaylistRules, String> {
    if root.children().any(has_nonblank_text) {
        return Err("Unexpected text in the rule document".into());
    }
    let match_mode = match root.attribute("LogicalOperator") {
        Some("1") => SmartMatchMode::All,
        Some("2") => SmartMatchMode::Any,
        value => return Err(format!("Unsupported match mode {value:?}")),
    };
    if let Some(attribute) = root.attributes().find(|attr| {
        attr.namespace().is_some()
            || !matches!(attr.name(), "Id" | "LogicalOperator" | "AutomaticUpdate")
    }) {
        return Err(format!("Unsupported rule setting {}", attribute.name()));
    }
    if let Some(value) = root.attribute("AutomaticUpdate")
        && !matches!(value, "0" | "1")
    {
        return Err(format!("Unsupported automatic update value {value:?}"));
    }
    let conditions = root
        .children()
        .filter(Node::is_element)
        .enumerate()
        .map(|(index, node)| {
            translate_condition(node, has_date)
                .map_err(|error| format!("Condition {} · {error}", index + 1))
        })
        .collect::<Result<_, _>>()?;
    SmartPlaylistRules::from_conditions(match_mode, conditions).map_err(|error| error.to_string())
}

fn translate_condition(node: Node<'_, '_>, has_date: bool) -> Result<SmartCondition, String> {
    use SmartField::*;
    use SmartOperator::*;
    if !node.has_tag_name("CONDITION")
        || node
            .children()
            .any(|child| child.is_element() || has_nonblank_text(child))
    {
        return Err(format!(
            "Unsupported rule element {}",
            node.tag_name().name()
        ));
    }
    if let Some(attribute) = node.attributes().find(|attr| {
        attr.namespace().is_some()
            || !matches!(
                attr.name(),
                "PropertyName" | "Operator" | "ValueUnit" | "ValueLeft" | "ValueRight"
            )
    }) {
        return Err(format!("Unsupported rule attribute {}", attribute.name()));
    }
    let property = node.attribute("PropertyName").ok_or("Missing field")?;
    let field = match property {
        "name" => Title,
        "artist" => Artist,
        "album" => Album,
        "genre" => Genre,
        "comments" => Comment,
        "bpm" => Bpm,
        "rating" => Rating,
        "key" => Key,
        "grouping" => Color,
        "stockDate" if has_date => DateAdded,
        "stockDate" => return Err("The database has no native Date Added column".into()),
        _ => return Err(format!("Unsupported field {property:?}")),
    };
    let code = node.attribute("Operator").ok_or("Missing operator")?;
    let operator = match code {
        "1" => Is,
        "2" => IsNot,
        "3" => Greater,
        "4" => Less,
        "5" => Between,
        "8" => Contains,
        "9" => DoesNotContain,
        "10" => StartsWith,
        "11" => EndsWith,
        _ => return Err(format!("Unsupported operator {code:?} for {property}")),
    };
    if !field.operators().contains(&operator) {
        return Err(format!("Unsupported operator {code:?} for {property}"));
    }
    if let Some(unit) = node.attribute("ValueUnit").filter(|unit| !unit.is_empty()) {
        return Err(format!("Unsupported value unit {unit:?} for {property}"));
    }
    let left = node.attribute("ValueLeft").ok_or("Missing rule value")?;
    let right = node
        .attribute("ValueRight")
        .filter(|value| !value.is_empty());
    let translate_value = |value: &str| -> Result<String, String> {
        let mapped = match field {
            // Native BPM and its bounds are the same integer hundredths stored in djmdContent.
            Bpm => value
                .parse::<u32>()
                .ok()
                .filter(|value| *value > 0)
                .map(|value| (f64::from(value) / 100.0).to_string()),
            Key => MusicalKey::parse_name(value).map(|key| key.to_string()),
            Color => value
                .parse::<u8>()
                .ok()
                .and_then(TrackColor::from_device_id)
                .map(|color| color.name().to_owned()),
            _ => Some(value.to_owned()),
        };
        mapped.ok_or_else(|| format!("Unrecognized {property} value {value:?}"))
    };
    let mut condition = SmartCondition::new(field, operator, translate_value(left)?);
    if operator == Between {
        condition.end = Some(translate_value(right.ok_or("Missing range end")?)?);
    } else if right.is_some() {
        return Err(format!("Unexpected second value for {property}"));
    }
    Ok(condition)
}

fn has_nonblank_text(node: Node<'_, '_>) -> bool {
    node.is_text() && node.text().is_some_and(|value| !value.trim().is_empty())
}
