// The staggered Rust example prepends the generated tile.
const placed=nuc.hdl.place_tile(tile);
const pins={...placed.inputs,...placed.outputs};
const driver=`
const pins=${JSON.stringify(pins)};
const read=k=>nuc.sim.read_bus({pins:pins[k]}).value;
const drive=(k,value)=>nuc.sim.set_bus({pins:pins[k],value,settle_ticks:0});
const step=ticks=>nuc.sim.step({ticks});
const words=()=>Array.from({length:6},(_,i)=>read("q"+(i+1)));
const report=(result,sel=0,window="—",change="—")=>{
 const out={result,sel,window,change};
 words().forEach((value,i)=>out["q"+(i+1)]=value);
 return out;
};
if(action==="reset"){nuc.sim.load({settle_ticks:100});return report("Cleared");}
const before=words(),index=params.address-1,valid=index>=0&&index<6;
drive("address",params.address);
drive("data",params.data);
step(12);
drive("write",1);
let seen=0,open=null,closed=null,changed=null,partial=false,misroute=false;
for(let tick=1;tick<=24;tick++){
 step(1);
 const sel=read("select");
 seen|=sel;
 if(sel!==((tick>=4&&tick<16&&valid)?1<<index:0))misroute=true;
 if(valid){
  const locks=pins["q"+params.address].map(pos=>nuc.sim.read({pos}).state.includes("locked=true"));
  const count=locks.filter(Boolean).length;
  if(count!==0&&count!==8)partial=true;
  if(count===0&&open===null)open=tick;
  if(count===8&&open!==null&&closed===null)closed=tick;
  const q=read("q"+params.address);
  if(changed===null&&q!==before[index])changed=tick;
 }
 if(tick===12)drive("write",0);
}
const ok=words().every((v,i)=>v===(i===index?params.data:before[i]));
const status=!ok?"Data mismatch":misroute?"Select mismatch":!valid?"Write inhibited":partial||open!==10||closed!==22?"Clock mismatch":"Stored in R"+params.address;
return report(status,seen,valid?open+" → "+closed+" gt":"Locked",changed===null?"Unchanged":changed+" gt");`;
nuc.ui.define({
 id:"bank",title:"Staggered registers · 6 × 8",
 description:"Orange carries the address, cyan carries data and magenta controls the locks. Each write pulses one physical enable. Addresses 0 and 7 leave all six words locked.",
 controls:[{id:"address",label:"Destination",kind:"bits",width:3,default:1,color:"#dd8825"},
           {id:"data",label:"Input byte",kind:"bits",width:8,default:165,color:"#139faf"}],
 presets:[[1,165],[2,90],[6,255],[0,0]].map(([address,data])=>({label:address?"R"+address+" · "+data.toString(16).toUpperCase():"Zero",values:{address,data}})),
 actions:[["write","Write byte"],["reset","Reset"]].map(([id,label])=>({id,label,mode:"simulation",code:"const action="+JSON.stringify(id)+";\n"+driver})),
 outputs:[{id:"result",label:"Write",kind:"value"},{id:"sel",label:"Selected",kind:"bits",width:6,color:"#985ccc"},
 ...Array.from({length:6},(_,i)=>({id:"q"+(i+1),label:"R"+(i+1),kind:"bits",width:8,color:"#3686cf"})),
 {id:"window",label:"Unlock → relock",kind:"value"},{id:"change",label:"Q changed",kind:"value"}]
});
return {blocks:tile.cells.length,words:6,bits:8};
