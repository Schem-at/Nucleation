// Run with JS Exec on a new HDL board. Apply a word and sample all receivers
// one game tick before the predicted edge, then again at the predicted edge.
const stack = x => ({origin:[x,1,0], width:32, pitch:2, group_bits:8, group_pitch:19});
const spec = {prefix:"data", from:stack(0), to:stack(20), max_skew_gt:0, supports:Array.from({length:32},(_,i)=>["orange","cyan","purple","lime"][i>>3]+"_concrete")};
const pins = x => Array.from({length:32}, (_,i) => [x,1 + Math.floor(i/8)*19 + (i%8)*2,0]);
const inputs = pins(0), outputs = pins(20);
for(const pos of inputs) nuc.hdl.add_input({name:"word",pos});
const plan = nuc.hdl.plan_bus(spec);
const route = nuc.hdl.route_bus(spec);
if (route.skew_gt || route.max_delay_gt !== plan.max_delay_gt) throw Error("Unexpected route timing");
for(const pos of pins(21)) nuc.hdl.put_block({pos,state:"minecraft:redstone_lamp[lit=false]"});
nuc.hdl.export_port({direction:"out", name:"received", pins:outputs});
const colors = ["#e99646","#168b9e","#a572d6","#309d67"];
const bytes = colors.map((color,i)=>({id:"b"+i,label:"Byte "+i,kind:"bits",width:8,color}));
const words = [[85,170,85,170],[170,85,170,85],[128,1,128,1],[255,255,255,255],[0,0,0,0]];
const labels = ["Alternating","Inverse","Byte boundaries","All high","All low"];
const code = `
const src=${JSON.stringify(inputs)},dst=${JSON.stringify(outputs)},delay=${route.max_delay_gt};
const read=()=>nuc.sim.read_bus({pins:dst}).value;
const old=read(), value=params.b0+256*params.b1+65536*params.b2+16777216*params.b3;
nuc.sim.set_bus({pins:src,value,settle_ticks:0});
nuc.sim.step({ticks:delay-1});
const early=read();
nuc.sim.step({ticks:1});
const result=read();
const out={edge:old===value?"Unchanged":early!==old?"Early transition":result!==value?"Late or missing bit":"Matched at "+delay+" gt"};
for(let i=0;i<4;i++)out["q"+i]=Math.floor(result/256**i)%256;
nuc.sim.step({ticks:5});
return out;`;
nuc.ui.define({
  id:"stack",title:"32-bit bus",description:"Four banks of eight. Toggle bits or choose a word, then drive the levers. Readback samples the receiving repeaters.",
  controls:bytes.map((b,i)=>({...b,default:words[0][i]})),
  presets:words.map(([b0,b1,b2,b3],i)=>({label:labels[i],values:{b0,b1,b2,b3}})),
  outputs:[{id:"edge",label:"Arrival",kind:"value"},...bytes.map((b,i)=>({...b,id:"q"+i}))],
  actions:[{id:"send",label:"Drive word",mode:"simulation",code}]
});
return {bits:route.bits,delay:route.max_delay_gt,skew:route.skew_gt,separators:route.separators,drc:nuc.hdl.drc({}).clean};
