use crate::blockpedia::physics::{self, Physics};
use crate::components::CrossKind;
use crate::pos::Dir;

/// A block descriptor split into its name and properties.
///
/// `minecraft:repeater[delay=2,facing=north]` becomes
/// `("minecraft:repeater", {delay: "2", facing: "north"})`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptor {
    /// The block's identifier.
    pub name: String,
    /// Its properties, in the order they appeared.
    pub properties: Vec<(String, String)>,
}

impl Descriptor {
    /// Split a descriptor string.
    pub fn parse(text: &str) -> Self {
        match text.split_once('[') {
            None => Descriptor {
                name: text.to_string(),
                properties: Vec::new(),
            },
            Some((name, rest)) => {
                let rest = rest.strip_suffix(']').unwrap_or(rest);
                let properties = rest
                    .split(',')
                    .filter(|part| !part.is_empty())
                    .filter_map(|part| part.split_once('='))
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect();
                Descriptor {
                    name: name.to_string(),
                    properties,
                }
            }
        }
    }

    /// A property's value.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.properties
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub(crate) fn physics(&self) -> Option<Physics> {
        lookup_physics(&self.name, |k| self.get(k))
    }

    /// A boolean property, defaulting to false.
    pub fn flag(&self, key: &str) -> bool {
        self.get(key) == Some("true")
    }

    /// The `facing` property as a direction.
    pub fn facing(&self) -> Option<Dir> {
        match self.get("facing")? {
            "down" => Some(Dir::Down),
            "up" => Some(Dir::Up),
            "north" => Some(Dir::North),
            "south" => Some(Dir::South),
            "west" => Some(Dir::West),
            "east" => Some(Dir::East),
            _ => None,
        }
    }

    /// Rebuild a descriptor with one property replaced.
    ///
    /// Used to find a block's opposite state — the powered twin of an unpowered
    /// repeater, say — without the caller assembling strings by hand.
    pub fn with(&self, key: &str, value: &str) -> String {
        self.with_values([(key, value)])
    }

    /// Rebuild a descriptor after replacing several properties.
    pub(super) fn with_values<const N: usize>(&self, values: [(&str, &str); N]) -> String {
        let mut props: smallvec::SmallVec<[(&str, &str); 8]> = self
            .properties
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        for (key, value) in values {
            let mut found = false;
            for (existing_key, existing_value) in &mut props {
                if *existing_key == key {
                    *existing_value = value;
                    found = true;
                }
            }
            if !found {
                props.push((key, value));
            }
        }
        format_descriptor(&self.name, &mut props)
    }
}

fn format_descriptor(name: &str, props: &mut [(&str, &str)]) -> String {
    if props.is_empty() {
        return name.to_string();
    }
    props.sort_unstable();
    let cap = name.len()
        + 2
        + props
            .iter()
            .map(|(k, v)| k.len() + v.len() + 2)
            .sum::<usize>();
    let mut out = String::with_capacity(cap);
    out.push_str(name);
    out.push('[');
    for (i, (k, v)) in props.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(k);
        out.push('=');
        out.push_str(v);
    }
    out.push(']');
    out
}

/// Look up blockpedia physics with pre-1.21.9 legacy name aliases (e.g.
/// `minecraft:chain` → `minecraft:iron_chain`).
fn lookup_physics<'a>(
    name: &str,
    prop: impl Fn(&str) -> Option<&'a str> + Copy,
) -> Option<Physics> {
    physics::lookup(name, prop).or_else(|| {
        (name == "minecraft:chain")
            .then(|| physics::lookup("minecraft:iron_chain", prop))
            .flatten()
    })
}

/// Zero-allocation borrowed view of a parsed block descriptor for internal
/// registration and table-building passes.
pub(super) struct DescriptorRef<'a> {
    pub(super) name: &'a str,
    pub(super) properties: smallvec::SmallVec<[(&'a str, &'a str); 6]>,
    // Resolve once per state for both registration passes and all rule tables.
    pub(super) physics: Option<Physics>,
}

impl<'a> DescriptorRef<'a> {
    pub(super) fn parse(text: &'a str) -> Self {
        let (name, rest) = text.split_once('[').unwrap_or((text, ""));
        let properties = rest
            .trim_end_matches(']')
            .split(',')
            .filter_map(|p| p.split_once('='))
            .collect();
        let mut d = Self {
            name,
            properties,
            physics: None,
        };
        d.physics = lookup_physics(name, |k| d.get(k));
        d
    }

    pub(super) fn kind(&self) -> &'static str {
        self.physics.map_or("", |p| p.kind())
    }

    pub(super) fn tagged(&self, tag: &str) -> bool {
        self.physics.is_some_and(|p| p.has_tag(tag))
    }

    pub(super) fn door(&self) -> bool {
        matches!(self.kind(), "minecraft:door" | "minecraft:weathering_copper_door")
    }

    pub(super) fn trapdoor(&self) -> bool {
        matches!(
            self.kind(),
            "minecraft:trapdoor" | "minecraft:weathering_copper_trapdoor"
        )
    }

    pub(super) fn cauldron(&self) -> bool {
        matches!(
            self.kind(),
            "minecraft:cauldron" | "minecraft:layered_cauldron" | "minecraft:lava_cauldron"
        )
    }

    pub(super) fn leaves(&self) -> bool {
        matches!(
            self.kind(),
            "minecraft:tinted_particle_leaves" | "minecraft:untinted_particle_leaves"
                | "minecraft:mangrove_leaves"
        )
    }

    pub(super) fn bulb(&self) -> bool {
        matches!(
            self.kind(),
            "minecraft:copper_bulb_block" | "minecraft:weathering_copper_bulb"
        )
    }

    pub(super) fn cross_kind(&self) -> Option<CrossKind> {
        match self.kind() {
            "minecraft:fence" if self.tagged("minecraft:wooden_fences") => Some(CrossKind::WoodenFence),
            "minecraft:fence" => Some(CrossKind::NetherFence),
            "minecraft:iron_bars" | "minecraft:stained_glass_pane" | "minecraft:weathering_copper_bar" => Some(CrossKind::Pane),
            _ => None,
        }
    }

    #[inline]
    pub(super) fn get(&self, key: &str) -> Option<&'a str> {
        self.properties
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| *v)
    }

    #[inline]
    pub(super) fn flag(&self, key: &str) -> bool {
        self.get(key) == Some("true")
    }

    #[inline]
    pub(super) fn facing(&self) -> Option<Dir> {
        match self.get("facing")? {
            "down" => Some(Dir::Down),
            "up" => Some(Dir::Up),
            "north" => Some(Dir::North),
            "south" => Some(Dir::South),
            "west" => Some(Dir::West),
            "east" => Some(Dir::East),
            _ => None,
        }
    }

    pub(super) fn with(&self, key: &str, value: &str) -> String {
        self.with_values([(key, value)])
    }

    pub(super) fn with_values<const N: usize>(&self, values: [(&str, &str); N]) -> String {
        let mut props: smallvec::SmallVec<[(&str, &str); 8]> =
            self.properties.iter().copied().collect();
        for (key, value) in values {
            let mut found = false;
            for (existing_key, existing_value) in &mut props {
                if *existing_key == key {
                    *existing_value = value;
                    found = true;
                }
            }
            if !found {
                props.push((key, value));
            }
        }
        format_descriptor(self.name, &mut props)
    }

    pub(super) fn to_owned(&self) -> Descriptor {
        Descriptor {
            name: self.name.to_string(),
            properties: self
                .properties
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        }
    }
}

pub(super) fn cross_state(d: &DescriptorRef<'_>, sides: [bool; 4], waterlogged: bool) -> String {
    let [north, east, south, west] = sides.map(|side| if side { "true" } else { "false" });
    d.with_values([
        ("north", north),
        ("east", east),
        ("south", south),
        ("west", west),
        ("waterlogged", if waterlogged { "true" } else { "false" }),
    ])
}
