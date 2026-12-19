// The staggered Rust example prepends the generated tile.
const placed=nuc.hdl.place_tile(tile);
const pins={address:placed.inputs.address,reject:placed.outputs.reject};
const driver=`
const pins=${JSON.stringify(pins)};
const sample=()=>0x7fffffff ^ nuc.sim.read_bus({pins:pins.reject}).value;
const show=v=>v===0?"None":Array.from({length:31},(_,i)=>(v&(1<<i))?"R"+(i+1):"").filter(Boolean).join(" + ");
let prev=sample(),start=prev,last=0,overlap=0,trace=[];
nuc.sim.set_bus({pins:pins.address,value:params.address,settle_ticks:0});
for(let tick=1;tick<=16;tick++){
  nuc.sim.step({ticks:1});
  const pick=sample();
  if(pick!==prev){trace.push(tick+" gt  "+show(pick));last=tick;}
  if(pick&(pick-1))overlap++;
  prev=pick;
}
const want=params.address===0?0:2**(params.address-1);
return {from:show(start),selected:show(prev),edge:last?last+" gt":"Unchanged",
  status:prev!==want?"Mismatch":overlap?"Overlap for "+overlap+" gt":"Settled",
  trace:trace.join("  →  ")||"No transition",a:prev&255,b:(prev>>>8)&255,c:(prev>>>16)&255,d:prev>>>24};`;
nuc.ui.define({
 id:"decode",title:"Register address · 5 bits",
 description:"Orange address rails feed purple spirals. A low line selects a word. Address 0 selects none. The panel samples every game tick and displays selections as lit bits.",
 controls:[{id:"address",label:"Address",kind:"bits",width:5,default:31,color:"#dd8825"}],
 presets:[0,1,6,7,16,31].map(address=>({label:address?"R"+address:"Zero",values:{address}})),
 actions:[{id:"select",label:"Apply address",mode:"simulation",code:driver}],
 outputs:[["selected","Selected"],["from","Previous"],["edge","Last change"],["status","Selection"],["trace","Transitions"]].map(([id,label])=>({id,label,kind:"value"}))
 .concat(["a","b","c","d"].map((id,i)=>({id,label:["R1–8","R9–16","R17–24","R25–31"][i],kind:"bits",width:i===3?7:8,color:"#a66bd3"})))
});
return {blocks:tile.cells.length,outputs:pins.reject.length};
