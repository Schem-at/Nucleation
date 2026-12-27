// Run with exec in a schematic workspace. Re-running updates the panel in place.
const panel = {
  id: "orbit",
  title: "Orbital workshop",
  description: "Shape a planet, its rings and its moon. Rebuilding replaces the last one, and undo brings it back.",
  controls: [
    { id: "radius", label: "Planet radius (blocks)", kind: "range", min: 6, max: 22, default: 16 },
    { id: "rings", label: "Rings", kind: "range", min: 0, max: 4, default: 3 },
    { id: "tilt", label: "Ring tilt (degrees)", kind: "range", min: -60, max: 60, default: 25 },
    { id: "climate", label: "Surface", kind: "select", default: "ember", options: [
      { label: "Ember · terracotta and gold", value: "ember" },
      { label: "Lagoon · prismarine and copper", value: "lagoon" },
    ] },
    { id: "moon", label: "Orbiting moon", kind: "toggle", default: true },
    { id: "light", label: "Highlight color", kind: "color", default: "#ffedb8" },
  ],
  presets: [
    { label: "Solstice (default)", values: { radius: 16, rings: 3, tilt: 25, moon: true, climate: "ember", light: "#ffedb8" } },
    { label: "Glacier", values: { radius: 12, rings: 2, tilt: -28, moon: false, climate: "lagoon", light: "#c7fafa" } },
    { label: "Dwarf", values: { radius: 8, rings: 1, tilt: 48, moon: true, climate: "ember", light: "#ffb771" } },
  ],
  actions: [{ id: "generate", label: "Rebuild planet", mode: "build", code: `
    const {radius: r, rings, moon, tilt, climate, light} = params;
    const family = (block, stem=block) => [block, stem+"_slab", stem+"_stairs"];
    const ember = [
      ...family("nether_bricks","nether_brick"), ...family("red_nether_bricks","red_nether_brick"),
      ...family("mangrove_planks","mangrove"), ...family("acacia_planks","acacia"),
      ...family("smooth_red_sandstone"), ...family("cut_copper"),
      ...family("birch_planks","birch"), ...family("smooth_sandstone"), ...family("smooth_quartz")
    ];
    const lagoon = [
      ...family("polished_blackstone"), ...family("deepslate_tiles","deepslate_tile"),
      ...family("dark_prismarine"), ...family("warped_planks","warped"), ...family("oxidized_cut_copper"),
      ...family("weathered_cut_copper"), ...family("prismarine"), ...family("prismarine_bricks","prismarine_brick"),
      ...family("smooth_quartz")
    ];
    const ice = climate === "lagoon";
    const bright = light.slice(1).match(/../g).map(v => parseInt(v,16));
    const gradient = (from,to,from_rgb,to_rgb) => ({kind:"gradient",from,to,from_rgb,to_rgb});
    const draw = opts => nuc.building.shape({...opts, smooth:true});
    // Gradient endpoints use block coordinates. Mirror one rounded offset
    // so odd radii keep the gradient centered on the planet.
    const offset = Math.round(r / 2);
    draw({shape:"sphere", center:[0,0,0], radius:r, hollow:2, palette:ice?lagoon:ember,
      brush:gradient([offset,-r,0],[-offset,r,0],ice?[10,36,54]:[69,15,33],bright)});
    for (let j=0; j<rings; j++) {
      const dist=r+5+j*5, angle=tilt*Math.PI/180;
      const points=Array.from({length:41},(_,i)=>{
        const t=i*Math.PI/20, x=dist*Math.cos(t);
        return [x*Math.cos(angle), x*Math.sin(angle), dist*Math.sin(t)];
      });
      const cool = (j%2===0) !== ice;
      draw({shape:"spline",points,radius:j===0?1.65:0.85,palette:cool?lagoon:ember,
        brush:gradient([-dist,0,0],[dist,0,0],cool?[15,60,76]:[135,63,30],cool?[174,238,222]:bright)});
    }
    if(moon) {
      const x=r+rings*5+8;
      draw({shape:"sphere",center:[-x,r,0],radius:3.5,palette:ice?ember:lagoon,
        brush:gradient([-x,r-3,0],[-x,r+3,0],[37,36,53],bright)});
    }
    // The last ring's centre line, or the planet itself without any.
    return {diameter:r*2+1, span:(rings ? r+rings*5 : r)*2+1};
  ` }],
  outputs: [
    { id: "diameter", label: "Planet diameter (blocks)", kind: "value" },
    { id: "span", label: "Width with rings (blocks)", kind: "value" },
  ],
};
nuc.ui.define(panel);
return nuc.ui.build({ id: panel.id, action: "generate" });
