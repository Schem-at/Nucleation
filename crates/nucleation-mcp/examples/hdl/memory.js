// JS Exec in an empty HDL workspace. Change these three settings or supply
// your own image in address order. The bit controls here support up to 32 bits.
const kind="rom", address_bits=5, width=32;
const depth=2**address_bits, mask=2**width-1;
const words=Array.from({length:depth},(_,i)=>
  [0,mask,2**(width-1),1][i]??((Math.imul(i,0x9e3779b9)^0xa55aa55a)>>>0)%(mask+1));
const spec={name:"memory",kind,address_bits,width};
if(kind==="rom")spec.words=words;
const mem=nuc.hdl.place_memory(spec);
const ram=kind==="ram";
const pins={...mem.inputs,q:mem.outputs.q??mem.outputs.q0};
const driver=`
const p=${JSON.stringify(pins)};
const set=(pins,value,settle_ticks)=>nuc.sim.set_bus({pins,value,settle_ticks});
const sample=()=>nuc.sim.read_bus({pins:p.q}).value;
const a=params.address;
const wait=${ram?64+depth:72};
const before=sample();
if(write){
  set(p.enable,0,0);
  set(p.clk,0,16);
  set(p.write_addr,a,0);
  set(p.data,params.data,0);
  set(p.enable,1,wait);
  set(p.clk,1,wait);
  set(p.clk,0,16);
  set(p.enable,0,0);
}
set(p.address??p.read_addr0,a,wait);
const q=sample();
const expected=${ram?"write?params.data:null":JSON.stringify(words)+"[a]??0"};
return {q,before,selected:"Word "+a,status:expected==null?"Read":q===expected?"Verified":"Mismatch"};`;
const controls=[{id:"address",label:"Address",kind:"bits",width:address_bits,default:1,color:"#e59630"}];
if(ram)controls.push({id:"data",label:"Write data",kind:"bits",width,default:mask,color:"#b674b4"});
const actions=[{id:"read",label:"Read",mode:"simulation",code:"const write=false;\n"+driver}];
if(ram)actions.push({id:"write",label:"Write + verify",mode:"simulation",code:"const write=true;\n"+driver});
nuc.ui.define({
  id:"words",title:kind.toUpperCase()+" · "+depth+" × "+width,
  description:ram?"Purple write and cyan read rails feed the locks and read gates. Blue carries data in and green carries data out.":"Each purple selector feeds the programmed taps. Green rails return data to the center. Read samples the physical output bus.",
  controls,actions,
  presets:[0,1,2,3,depth/2,depth-1].map(address=>({label:"W"+address,values:ram?{address,data:words[address]}:{address}})),
  outputs:[{id:"selected",label:"Addressed",kind:"value"},{id:"status",label:"Result",kind:"value"},
    ...[["q","Data out"],["before","Previous output"]].map(([id,label])=>({id,label,kind:"bits",width,color:"#339b69"}))]
});
return {kind,depth,width,layout:mem.layout,bounds:mem.bounds,blocks:mem.blocks,repeaters:mem.repeaters};
