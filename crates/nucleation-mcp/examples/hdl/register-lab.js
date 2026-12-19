// The register_lab Rust example prepends the physical tile.
const placed = nuc.hdl.place_tile(tile);
const src = placed.inputs, dst = placed.outputs;
const bus = nuc.hdl.route_bus({
  prefix:"transfer",from:dst["a.q"],to:src["b.d"],max_skew_gt:0,
  supports:Array.from({length:16},(_,i)=>i<8?"light_blue_concrete":"lime_concrete")
});
const column = (x,z=0)=>Array.from({length:16},(_,i)=>[x,2*i,z]);
const pins = {
  clock:src.clock,d:src["a.d"],a:dst["a.q"],b:dst["b.q"],
  stall:[...src["a.stall"],...src["b.stall"]],
  flush:[...src["a.flush"],...src["b.flush"]],
  lock:[...column(2,1),...column(10,1)],receiver:column(9),input:column(1)
};
const probe=nuc.hdl.measure_register({
  clock:pins.clock[0],data:pins.d,storage:column(2),q:pins.a,
  receivers:column(1),period_gt:32,high_gt:12,hold_gt:22,max_skew_gt:0
});
if(!probe.pass)throw Error(probe.failures.join(", "));
const drc=nuc.hdl.drc({include_internal:true});
if(!drc.clean)throw Error(JSON.stringify(drc.issues.slice(0,3)));
const driver=`
const pins=${JSON.stringify(pins)};
const read=k=>nuc.sim.read_bus({pins:pins[k]}).value;
const drive=(k,value)=>nuc.sim.set_bus({pins:pins[k],value,settle_ticks:0});
const step=ticks=>nuc.sim.step({ticks});
const status=(event,window="—",qtime="—",slack="—",setup="—")=>({
  a:read("a"),b:read("b"),event,window,qtime,slack,setup
});
if(action==="reset"){
  nuc.sim.load({settle_ticks:200});
  return status("Cleared");
}
const beforeA=read("a"),beforeB=read("b");
const hold=params.mode==="stall",bubble=params.mode==="bubble",clear=params.mode==="clear";
drive("stall",hold?3:0);
drive("flush",clear?3:bubble?1:0);
step(20);
const word=params.lo+256*params.hi;
if(params.launch===0)drive("d",word);
const wantA=hold?beforeA:clear||bubble?0:word;
const wantB=hold?beforeB:clear?0:beforeA;
const all=4294967295;
let unlock=null,relock=null,partial=false,change=null,last=null,arrival=null;
let lastInput=null,input=read("input");
let a=read("a"),b=read("b"),rcv=read("receiver"),windows=0;
drive("clock",1);
for(let t=1;t<=32;t++){
  step(1);
  const lock=read("lock"),na=read("a"),nb=read("b"),d=read("receiver");
  const incoming=read("input");
  if(incoming!==input){lastInput=t;input=incoming;}
  if(lock!==all && lock!==0)partial=true;
  if(lock===0){if(unlock===null)unlock=t; windows++;}
  if(unlock!==null&&relock===null&&lock===all)relock=t;
  if(na!==a||nb!==b){if(change===null)change=t;last=t;}
  if(d!==rcv&&arrival===null)arrival=t;
  a=na;b=nb;rcv=d;
  if(t===12)drive("clock",0);
  if(t===params.launch)drive("d",word);
}
const frame=unlock===null?"Locked":unlock+" → "+relock+" gt";
const qtime=change===null?"Unchanged":change===last?change+" gt":change+" → "+last+" gt";
const setup=lastInput===null||unlock===null?"Stable":(unlock-lastInput)+" gt";
const slack=arrival===null||relock===null?"No transfer":(arrival-relock)+" gt";
let event=hold?"Stalled":clear?"Flushed":bubble?"Bubble inserted":"Word advanced";
if(partial || (hold?windows!==0:windows!==4||relock-unlock!==4))event="Clock mismatch";
else if(a!==wantA||b!==wantB)event="Capture missed";
else if(arrival!==null&&relock!==null&&arrival<=relock)event="Hold risk";
else if(change!==last)event="Split transition";
else if(!hold&&!clear&&!bubble&&lastInput!==null&&lastInput>=unlock)event="Late data";
return status(event,frame,qtime,slack,setup);
`;
nuc.ui.define({
  id:"pair",title:"Pipeline · 16 bit",
  description:"One clock drives both stages. On each pulse A takes the input and B takes the old A. Delay the data to test capture.",
  controls:[
    {id:"hi",kind:"bits",width:8,label:"High byte",default:165,color:"#3584db"},
    {id:"lo",kind:"bits",width:8,label:"Low byte",default:90,color:"#3584db"},
    {id:"mode",kind:"select",label:"Control",default:"load",options:[
      {value:"load",label:"Advance"},{value:"stall",label:"Stall both"},
      {value:"bubble",label:"Flush A only"},{value:"clear",label:"Flush both"}]},
    {id:"launch",kind:"range",label:"Data launch · gt after clock",min:0,max:22,step:1,default:0}
  ],
  presets:[
    {label:"A55A",values:{hi:165,lo:90,mode:"load",launch:0}},
    {label:"5AA5",values:{hi:90,lo:165,mode:"load",launch:0}},
    {label:"Late input",values:{hi:255,lo:255,mode:"load",launch:20}}
  ],
  actions:[["pulse","Clock once"],["reset","Reset"]].map(([id,label])=>({
    id,label,mode:"simulation",code:"const action="+JSON.stringify(id)+";\n"+driver
  })),
  outputs:[
    {id:"event",label:"Capture",kind:"value"},
    {id:"a",label:"Stage A",kind:"bits",width:16,color:"#3584db"},
    {id:"b",label:"Stage B",kind:"bits",width:16,color:"#329e5c"},
    {id:"window",label:"Unlock → relock",kind:"value"},
    {id:"qtime",label:"Output change",kind:"value"},
    {id:"setup",label:"A input before unlock",kind:"value"},
    {id:"slack",label:"B input after relock",kind:"value"}
  ]
});
return {busDelay:bus.max_delay_gt,busSkew:bus.skew_gt,clockSkew:probe.max_skew_gt,clean:drc.clean};
