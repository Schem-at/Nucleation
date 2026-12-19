//! Plan and place physical memories using the same geometry and pin order.
use super::*;
use nucleation_hdl::{
    hardware::straight::{mirrored_decoder, mirrored_rom},
    hardware::straight_ram::straight_ram,
};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Decoder,
    Rom,
    Ram,
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum Word {
    Number(u64),
    Hex(String),
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Request {
    name: String,
    kind: Kind,
    address_bits: usize,
    width: Option<usize>,
    words: Option<Vec<Word>>,
    #[serde(default)]
    origin: Point,
}

impl Request {
    fn generate(self) -> Result<(&'static str, Tile), String> {
        let bits = self.address_bits;
        if !(4..=8).contains(&bits) || self.name.trim().is_empty() {
            return Err("use a nonempty instance name and 4..=8 address bits".into());
        }
        let width = self.width.unwrap_or(8);
        if !(1..=64).contains(&width) {
            return Err("width must be 1..=64".into());
        }
        if self.words.is_some() && !matches!(self.kind, Kind::Rom) {
            return Err("only ROM accepts an image".into());
        }
        let (kind, result) = match self.kind {
            Kind::Decoder => {
                if self.width.is_some() {
                    return Err("decoder has one reject pin per address, omit width".into());
                }
                ("mirrored_decoder", mirrored_decoder(bits))
            }
            Kind::Rom => {
                let words = self.words.ok_or("ROM requires words in address order")?;
                let image = words
                    .into_iter()
                    .map(|w| match w {
                        Word::Number(v) => Ok(v),
                        Word::Hex(s) => u64::from_str_radix(
                            s.strip_prefix("0x")
                                .or_else(|| s.strip_prefix("0X"))
                                .unwrap_or(&s),
                            16,
                        )
                        .map_err(|_| format!("invalid hex word {s:?}")),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                ("mirrored_rom", mirrored_rom(bits, width, &image))
            }
            Kind::Ram => ("ram", straight_ram(bits, width)),
        };
        let mut tile = result.map_err(|e| e.to_string())?;
        // Generated cells lack persistent net names. Resolve their visual wire
        // connections without attributing unrelated signals to the same net.
        let labels = std::mem::take(&mut tile.build.labels);
        for (&p, state) in &tile.build.cells {
            if state.starts_with("minecraft:redstone_wire[") {
                tile.build.labels.insert(p, String::new());
            }
        }
        nucleation_hdl::verify::wires::resolve_wire_shapes(&mut tile.build)?;
        tile.build.labels = labels;
        Ok((kind, tile))
    }
}

pub(super) fn register(reg: &mut OpRegistry) {
    for (name,mutates,summary) in [
        ("hdl.plan_memory",false,"Preview physical bounds, pins and costs for a decoder, ROM or RAM. Use 4–8 address bits. ROM words are unsigned integers or hex strings, zero-padded to depth."),
        ("hdl.place_memory",true,"Place a mirrored decoder, fixed ROM or clocked RAM. Use 4–8 address bits and 1–64 data bits. Omit width for decoder. ROM accepts hex strings for wide words."),
    ]{
        reg.register(OpSpec{
            name,domain:"hdl",mutates,long_running:true,summary,
            tags:&["memory","register","decoder","rom","ram","bus"],
            args_schema:json!(schemars::schema_for!(Request)),
            ts_sig:"(args:{name:string;kind:'decoder'|'rom'|'ram';address_bits:number;width?:number;words?:(number|string)[];origin?:P3}): PlacedTile & {depth:number;repeaters:number;glass:number;layout:string}",
            handler:Arc::new(move|s,id,a|{
                let req:Request=serde_json::from_value(a.clone()).map_err(|e|e.to_string())?;
                let name=req.name.clone();
                let origin=req.origin;
                let bits=req.address_bits;
                let (kind,tile)=req.generate()?;
                let depth=1usize<<bits;
                let count=|prefix:&str|tile.build.cells.values().filter(|v|v.starts_with(prefix)).count();
                let repeaters=count("minecraft:repeater");
                let glass=count("minecraft:glass");
                let (lo,hi)=tile.build.bounds();
                for (a,b,c) in [(lo.0,hi.0,origin.0),(lo.1,hi.1,origin.1),(lo.2,hi.2,origin.2)]{
                    if a.checked_add(c).is_none()||b.checked_add(c).is_none(){return Err("memory origin out of range".into());}
                }
                let place=|h:&mut HdlBoardState| place_tile_and_record(h,&name,kind,tile,origin,false,false);
                let mut result=if mutates {
                    s.with_ws_mut(id,|ws|place(ensure_hdl(ws)?))?
                }else{
                    place(&mut HdlBoardState::default())?
                };
                result["depth"]=json!(depth);
                result["repeaters"]=json!(repeaters);
                result["glass"]=json!(glass);
                result["layout"]=json!(if kind=="ram"{"straight"}else{"mirrored"});
                Ok(result)
            }),
        });
    }
}
