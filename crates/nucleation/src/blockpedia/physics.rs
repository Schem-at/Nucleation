//! State-specific Java predicates from the versioned Blockpedia snapshot.
//! These describe the state in isolation, with air on every side. Dynamic
//! collision (notably moving pistons) still needs a simulation's world.
type Axis = (&'static str, &'static [&'static str]);
#[derive(Debug)]
struct Block {
    id: &'static str,
    kind: &'static str,
    tags: &'static [u16],
    axes: &'static [Axis],
    states: &'static [u16],
    entity: bool,
    strength: f32,
}
#[derive(Debug)]
struct State {
    flags: u16,
    sturdy: u8,
    connects: u8,
    push: &'static str,
    instrument: &'static str,
    blast: f32,
}

/// Default component data and the block placed by a registered item.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ItemFacts {
    pub id: &'static str,
    pub stack_size: u32,
    pub block_id: Option<&'static str>,
}

/// Placement quantity for an ingredient of a block state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ItemCount {
    Fixed(u32),
    /// Missing or unrecognized property values use the registry default.
    ByProperty {
        property: &'static str,
        default: u32,
        values: &'static [(&'static str, u32)],
    },
    /// Multiface blocks cost one per enabled face. A bare block descriptor
    /// with no known attachment represents one placement.
    Faces(&'static [&'static str]),
}

impl ItemCount {
    pub fn resolve<'a>(self, get: impl Fn(&str) -> Option<&'a str>) -> u32 {
        match self {
            Self::Fixed(n) => n,
            Self::ByProperty {
                property,
                default,
                values,
            } => get(property)
                .and_then(|v| values.iter().find(|(key, _)| *key == v))
                .map_or(default, |(_, n)| *n),
            Self::Faces(keys) => keys
                .iter()
                .filter(|key| get(key) == Some("true"))
                .count()
                .max(1) as u32,
        }
    }
}

/// One ingredient of a registered block's placement recipe.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlacementRule {
    pub item: &'static str,
    pub stack_size: u32,
    pub item_count: ItemCount,
}

/// Look up an item by short or namespaced ID. Unknown namespaces never
/// fall back to vanilla items.
pub fn get_item(id: &str) -> Option<&'static ItemFacts> {
    let name = id.strip_prefix("minecraft:").unwrap_or(id);
    ITEMS
        .binary_search_by_key(&name, |item| item.id.strip_prefix("minecraft:").unwrap())
        .ok()
        .map(|index| &ITEMS[index])
}

/// Registry maximum for a default item stack, before per-stack overrides.
pub fn item_max_stack_size(id: &str) -> Option<u32> {
    get_item(id).map(|item| item.stack_size)
}

/// The complete recipe. A known, generated part has an empty slice and
/// an unregistered block has no recipe.
pub fn placement_rules(id: &str) -> Option<&'static [PlacementRule]> {
    let name = id.strip_prefix("minecraft:").unwrap_or(id);
    BLOCKS
        .binary_search_by_key(&name, |b| b.id)
        .ok()
        .map(|index| PLACEMENTS[index])
}

include!(concat!(env!("OUT_DIR"), "/physics.rs"));

/// Cheap borrowed view of one block state. Look it up once during registration.
#[derive(Clone, Copy, Debug)]
pub struct Physics {
    block: &'static Block,
    state: &'static State,
}

/// Fast bulk check for a namespaced air ID without a full state lookup.
pub fn is_air(id: &str) -> bool {
    AIR.contains(&id)
}

/// Short names mean the vanilla namespace. Unknown blocks have no facts.
/// Missing properties use the block's own default, as do unknown property
/// values from other versions. Only axes relevant to these facts are read.
pub fn lookup<'a>(name: &str, get: impl Fn(&str) -> Option<&'a str>) -> Option<Physics> {
    let id = name.strip_prefix("minecraft:").unwrap_or(name);
    let block = &BLOCKS[BLOCKS.binary_search_by_key(&id, |b| b.id).ok()?];
    let mut index = 0;
    for &(key, values) in block.axes {
        index *= values.len();
        if let Some(value) = get(key) {
            index += values.iter().position(|v| *v == value).unwrap_or(0);
        }
    }
    Some(Physics {
        block,
        state: &STATES[block.states[index] as usize],
    })
}

/// Resolve a block descriptor such as `oak_slab[type=double]`.
pub fn descriptor(text: &str) -> Option<Physics> {
    let (name, props) = text.split_once('[').unwrap_or((text, ""));
    let props = props.strip_suffix(']').unwrap_or(props);
    lookup(name, |key| {
        props
            .split(',')
            .filter_map(|p| p.split_once('='))
            .find_map(|(k, v)| (k == key).then_some(v))
    })
}

fn direction(name: &str) -> u8 {
    match name {
        "north" => 1,
        "south" => 2,
        "west" => 4,
        "east" => 8,
        "up" => 16,
        "down" => 32,
        _ => 0,
    }
}

impl Physics {
    /// Vanilla block type from the semantics table.
    pub fn kind(self) -> &'static str {
        self.block.kind
    }
    /// Whether the vanilla registry includes the block in this namespaced tag.
    pub fn has_tag(self, name: &str) -> bool {
        TAGS.binary_search(&name)
            .is_ok_and(|n| self.block.tags.contains(&(n as u16)))
    }
    /// Java redstone conductor predicate. Independent of the visible model.
    pub fn redstone_conductor(self) -> bool {
        self.state.flags & 1 != 0
    }
    /// Full rendered cube for this state, measured separately from conduction.
    pub fn full_cube(self) -> bool {
        self.state.flags & 2048 != 0
    }
    /// Blockpedia's transparency convention, independent of collision.
    pub fn transparent(self) -> bool {
        !self.can_occlude()
    }
    /// Whether collision fills a unit cube.
    pub fn collision_full_cube(self) -> bool {
        self.state.flags & 2 != 0
    }
    /// Whether the block may occlude adjacent faces.
    pub fn can_occlude(self) -> bool {
        self.state.flags & 4 != 0
    }
    /// Whether Java treats this state as air.
    pub fn is_air(self) -> bool {
        self.state.flags & 8 != 0
    }
    /// Whether this state can emit a redstone signal.
    pub fn signal_source(self) -> bool {
        self.state.flags & 16 != 0
    }
    /// Whether dust can survive on the top of this state.
    pub fn wire_support(self) -> bool {
        self.state.flags & 32 != 0
    }
    /// Dust can climb a valid support or a trapdoor.
    pub fn wire_climb(self) -> bool {
        self.wire_support() || self.state.flags & 64 != 0
    }
    /// Whether this state would fail its survival check surrounded by air.
    pub fn requires_support(self) -> bool {
        self.state.flags & 128 != 0
    }
    /// Implements Java's Fallable interface, including conditional falls.
    pub fn has_gravity(self) -> bool {
        self.state.flags & 256 != 0
    }
    /// Game master block or item.
    pub fn operator_only(self) -> bool {
        self.state.flags & 512 != 0
    }
    /// A dynamic shape may need world context beyond these isolated facts.
    pub fn dynamic_shape(self) -> bool {
        self.state.flags & 1024 != 0
    }
    /// Full-face support in the specified direction.
    pub fn sturdy(self, face: &str) -> bool {
        self.state.sturdy & direction(face) != 0
    }
    /// Full-face support above this block.
    pub fn sturdy_up(self) -> bool {
        self.sturdy("up")
    }
    /// Horizontal direction from the wire toward this state.
    pub fn wire_connects(self, dir: &str) -> bool {
        self.state.connects & direction(dir) != 0
    }
    /// Java piston push reaction before mechanism-specific checks.
    pub fn push_reaction(self) -> &'static str {
        self.state.push
    }
    /// Instrument this state supplies to a note block.
    pub fn instrument(self) -> &'static str {
        self.state.instrument
    }
    /// Java explosion resistance.
    pub fn blast_resistance(self) -> f32 {
        self.state.blast
    }
    /// Whether the block carries a block entity.
    pub fn has_block_entity(self) -> bool {
        self.block.entity
    }
    /// Default state's destroy speed (hardness).
    pub fn destroy_speed(self) -> f32 {
        self.block.strength
    }
}
