//! Block-state descriptors: `minecraft:name[key=value,...]`, keys sorted — the
//! spelling mc-tick interns, vanilla prints and traces record.

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

/// Prefix a bare id with `minecraft:`.
pub fn namespaced(id: &str) -> String {
    if id.contains(':') {
        id.to_string()
    } else {
        format!("minecraft:{id}")
    }
}

/// Split a descriptor into its name and properties.
pub(crate) fn split_state(state: &str) -> (&str, Vec<(&str, &str)>) {
    let Some((name, props)) = state.split_once('[') else {
        return (state, Vec::new());
    };
    let props = props.trim_end_matches(']').split(',');
    (name, props.filter_map(|p| p.split_once('=')).collect())
}

/// Join a name and properties, sorting the keys.
pub(crate) fn render_state<K, V>(name: &str, props: impl IntoIterator<Item = (K, V)>) -> String
where
    K: Into<String>,
    V: Into<String>,
{
    let props: BTreeMap<String, String> = props
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
    if props.is_empty() {
        return name.to_string();
    }
    let props: Vec<String> = props.iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("{name}[{}]", props.join(","))
}

/// Namespace a descriptor and sort its properties, adding none.
pub(crate) fn normalize(state: &str) -> String {
    let (name, props) = split_state(state);
    render_state(&namespaced(name), props)
}

/// The full state a partial descriptor names: unlisted properties take the
/// block's default, as they do in `/setblock`.
pub fn complete(state: &str) -> Result<String, String> {
    let (name, props) = split_state(state);
    let name = namespaced(name);
    let defaults = defaults()
        .get(name.trim_start_matches("minecraft:"))
        .ok_or_else(|| format!("unknown block {name}"))?;
    let mut full = defaults.clone();
    for (key, value) in props {
        match full.get_mut(key) {
            Some(slot) => *slot = value.to_string(),
            None => return Err(format!("{name} has no property {key:?}")),
        }
    }
    Ok(render_state(&name, full))
}

/// Default properties for every block, from Blockpedia's offline snapshot.
fn defaults() -> &'static HashMap<String, BTreeMap<String, String>> {
    static DEFAULTS: OnceLock<HashMap<String, BTreeMap<String, String>>> = OnceLock::new();
    DEFAULTS.get_or_init(|| {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Row {
            name: String,
            #[serde(default)]
            default_properties: BTreeMap<String, String>,
        }
        let gz =
            &include_bytes!("../../../nucleation/data/blockpedia/prismarinejs_blocks.json.gz")[..];
        let rows: Vec<Row> = serde_json::from_reader(flate2::read::GzDecoder::new(gz))
            .expect("the bundled Blockpedia snapshot parses");
        rows.into_iter()
            .map(|r| (r.name, r.default_properties))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_partial_state_takes_vanilla_defaults() {
        assert_eq!(
            complete("repeater[delay=3]").expect("known"),
            "minecraft:repeater[delay=3,facing=north,locked=false,powered=false]"
        );
        assert_eq!(complete("stone").expect("known"), "minecraft:stone");
        assert!(complete("repeater[dleay=3]").is_err());
        assert!(complete("no_such_block").is_err());
    }
}
