// Run in JS Exec after loading RWM001 in a fresh schematic workspace.
// Y increases with bit significance. The button is a write strobe only.
const addr=Array.from({length:8},(_,i)=>[34,2+2*i,70]);
const data=Array.from({length:8},(_,i)=>[34,22+2*i,70]);
const lamps=Array.from({length:8},(_,i)=>[34,22+2*i,0]);
const pins=[...addr,[34,18,70],...data];
const driver=`
const pins=${JSON.stringify(pins)}, lamps=${JSON.stringify(lamps)};
const a=params.addr;
const drive=value=>nuc.sim.set_bus({pins,value,settle_ticks:48});
const sample=pins=>nuc.sim.read_bus({pins}).value;
// The last decoder group has a nonsequential literal pattern.
// Use measured word locations only for probing, never to drive a cell.
const physical={221:240,222:241,223:242,240:243,241:244,242:245,243:246,
 244:221,245:247,246:248,247:249,248:250,249:251,250:252,251:253,
 252:254,253:255,254:222,255:223}[a]??a;
const side=(physical>>4)&1;
const x=1+36*side+2*(physical&15);
const y=20+((physical&1)^side);
const z=10+16*(physical>>6)+2*((physical>>5)&1);
const storage=Array.from({length:8},(_,i)=>[x,y+i*2,z]);
const before=sample(storage);
let rail="—";
if(write){
 drive(a+256+512*params.data);
 rail=nuc.sim.read({pos:[65,17,67]}).power;
 nuc.sim.poke({pos:[34,20,70],action:"use"});
 nuc.sim.step({ticks:48});
}
drive(a);
const cell=sample(storage),out=sample(lamps);
const result=cell!==out?"Lamp mismatch":write?(out===params.data?"Write verified":"Write mismatch"):"Read";
return {result,before,cell,out,location:[x,y,z].join(", "),rail:String(rail)};`;
nuc.ui.define({
 id:"memory",title:"RWM001 · 256 × 8",
 description:"Read samples the output lamps. Write pulses the button and checks the stored byte against the lamps. Try FF then 00 at address 247.",
 controls:[{id:"addr",label:"Address",kind:"bits",width:8,default:247,color:"#e59630"},
           {id:"data",label:"Write data",kind:"bits",width:8,default:255,color:"#be4952"}],
 presets:[[247,255],[247,0],[0,165],[255,90]].map(([addr,data])=>({label:addr+" · "+data.toString(16).toUpperCase().padStart(2,"0"),values:{addr,data}})),
 actions:[["read","Read"],["write","Write + verify"]].map(([id,label])=>({id,label,mode:"simulation",code:"const write="+(id==="write")+";\n"+driver})),
 outputs:[{id:"result",label:"Result",kind:"value"},
 ...[["out","Lamps"],["cell","Stored"],["before","Previous"]].map(([id,label])=>({id,label,kind:"bits",width:8,color:"#339b99"})),
 {id:"location",label:"Bit 0 · X, Y, Z",kind:"value"},
 {id:"rail",label:"Write rail · X 65",kind:"value"}]
});
return {addressBits:addr.length,dataBits:data.length};
