// External control for a physical compute plane. Results only come from redstone.
const p=__PINS__;
const decode=__MODES__;
const driver=`
const p=${JSON.stringify(p)}, decode=${JSON.stringify(decode)};
const steps=[];
const set=(id,value,ticks=0)=>steps.push({pins:p[id],value,ticks});
const controls=op=>{for(const [id,modes] of decode)set(id,+modes.includes(op));};
function store(rd){
    set("rf.write_addr",rd);
    set("rf.enable",1,60);
    set("rf.clk",1,60);
    set("rf.clk",0);
    set("rf.enable",0,100);
}
controls("");
for (const [slot,word] of [params.a,params.b].entries()){
    set("inp.args.write_addr",slot);
    set("inp.args.data",word);
    set("inp.args.enable",1,16);
    set("inp.args.clk",1,40);
    set("inp.args.clk",0);
    set("inp.args.enable",0);
    set("inp.sel",slot);
    set("inp.en",1,300);
    store(slot+1);
    set("inp.en",0);
}
set("rf.read_addr0",1);
set("rf.read_addr1",2);
controls(params.op);
steps.push({ticks:500,sample:p["rf.data"]});
store(3);
controls("");
set("rf.read_addr0",3);
set("rf.read_addr1",3);
steps.push({ticks:120,sample:p["rf.q0"]},{ticks:0,sample:p["rf.q1"]});
const [wb,x,y]=nuc.sim.sequence({steps}).samples.map(s=>s.value);
return {wb,x,y,signed:x|0,agree:wb===x&&x===y};
`;
return nuc.ui.define({
    id:"compute", title:"FP32  /  Compute layer",
    description:"Load R1 and R2 through MMIO. Issue one integer micro-op, write R3, then compare both physical read ports. Shift counts use B[4:0].",
    controls:[
        {id:"op",kind:"select",label:"Micro-op",default:"mul",options:["add","sub","xor","sltu","and","or","mul","sll","srl","sra","clz"].map(value=>({value,label:value.toUpperCase()}))},
        {id:"a",kind:"bits",width:32,label:"R1",default:37,color:"#60c8ff"},
        {id:"b",kind:"bits",width:32,label:"R2",default:13,color:"#a797ff"}
    ],
    presets:[["37 × 13","mul",37,13],["Carry wrap","add",4294967295,1],["Sign extend","sra",2147483649,16],["Leading zeros","clz",128,0]].map(([label,op,a,b])=>({label,values:{op,a,b}})),
    actions:[{id:"issue",mode:"simulation",label:"Execute → R3",code:driver}],
    outputs:[
        {id:"signed",label:"Signed result",kind:"value"},
        {id:"agree",label:"Both copies match writeback",kind:"flag"},
        ...[["wb","Writeback"],["x","R3   /   Port A"],["y","R3   /   Port B"]].map(([id,label])=>({id,label,kind:"bits",width:32,color:"#44c6ad"}))
    ]
});
