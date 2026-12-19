// The mirrored Rust example prepends the generated decoder and pin map.
const placed=nuc.hdl.place_tile({
  name:"mirrored", inputs:tile.inputs, outputs:tile.outputs,
  cells:tile.cells.map(([x,y,z,i])=>({pos:[x,y,z],state:tile.palette[i]}))
});
const driver=`
const address=${JSON.stringify(placed.inputs.address)};
const reject=${JSON.stringify(placed.outputs.reject)};
// The bits array preserves all 256 contacts. A low mismatch line selects a word.
function sample(){
  const pins=nuc.sim.read_bus({pins:reject}).bits;
  const words=[];
  pins.forEach((high,i)=>{if(!high)words.push(i);});
  return words;
}
const show=words=>words.length===1?"Word "+words[0]:words.length?words.length+" words":"None";
const start=sample(), a=params.address, base=a&240;
let prev=start, last=0, overlap=0, gap=0;
nuc.sim.set_bus({pins:address,value:a,settle_ticks:0});
for(let tick=1;tick<=24;tick++){
  nuc.sim.step({ticks:1});
  const picked=sample();
  if(picked.join()!==prev.join())last=tick;
  if(picked.length>1)overlap++;
  if(!picked.length)gap++;
  prev=picked;
}
const mask=prev.reduce((v,n)=>n>=base&&n<base+16?v|(1<<(n-base)):v,0);
return {selected:show(prev),from:show(start),edge:last?last+" gt":"Unchanged",
  status:prev.length===1&&prev[0]===a?"Matched":"Mismatch",
  overlap:overlap+" gt",gap:gap+" gt",mask,
  group:"Row "+(a>>6)+" · "+(a&32?"+Z":"−Z")+" · "+(a&16?"right":"left"),
  location:reject[a].join(", ")};`;
nuc.ui.define({
  id:"mirror",title:"Mirrored decoder · 8 bits",
  description:"Orange rails feed two arms. Bits 0–3 choose a tap, 4 the arm, 5 the face and 6–7 the row. Watch for multiple selections before enabling writes.",
  controls:[{id:"address",label:"Address",kind:"bits",width:8,default:255,color:"#dd8825"}],
  presets:[0,15,16,31,32,64,255].map(address=>({label:String(address),values:{address}})),
  actions:[{id:"select",label:"Apply address",mode:"simulation",code:driver}],
  outputs:[["selected","Selected"],["from","Previous"],["status","Result"],["edge","Last change"],
    ["overlap","Multiple words"],["gap","No word"],["group","Target"],["location","Target X, Y, Z"]]
    .map(([id,label])=>({id,label,kind:"value"}))
    .concat([{id:"mask",label:"Selected taps on target arm",kind:"bits",width:16,color:"#339b99"}])
});
return {blocks:tile.cells.length,outputs:placed.outputs.reject.length};
