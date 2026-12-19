// The exporter inserts the final contacts in schematic coordinates.
const pins = __PINS__;
const ops = ["Add", "Subtract", "Multiply", "Divide", "Exp", "Log", "Sin", "Cos"];
const driver = `
const p = ${JSON.stringify(pins)};
const steps = [];
function set(pins, value, ticks) { steps.push({pins, value, ticks}); }
function clock() { set(p.clk, 1, 40); set(p.clk, 0, 660); }
if (mode === "start") {
    set([...p.wclk, ...p.we, ...p.clk, ...p.status], 8, 80);
    for (const [slot,word] of [params.a,params.b,+params.op].entries()) {
        set([...p.data,...p.addr,...p.we],word + (slot+4)*4294967296,12);
        set(p.wclk,1,40);
        set([...p.wclk,...p.we],0,16);
    }
    set(p.reset,1,700);
    clock();
    set(p.reset,0,700);
} else if (mode !== "read") {
    set(p.status,1,80);
    for (let i=0; i<count; ++i) {
        clock();
        Object.assign(steps[steps.length-1], {sample:p.bus,stop_if:1});
    }
}
if (steps.length) nuc.sim.sequence({steps});
const read=pins=>nuc.sim.read_bus({pins}).value;
const done=read(p.done)===1;
let value=null;
if (done) {
    const r=nuc.sim.sequence({steps:[
        {pins:p.status,value:0,ticks:80,sample:p.bus},
        {pins:p.status,value:1,ticks:80,sample:p.bus,expect:1}
    ]});
    if(!r.passed) throw Error("Readback did not return to DONE");
    value=r.samples[0].value;
}
const f=new DataView(new ArrayBuffer(4));
if(done)f.setUint32(0,value);
return {pc:read(p.pc),done,
    number:done?(value===2147483648?"−0":String(f.getFloat32(0))):"Waiting for HALT",
    ...(done?{word:value,sign:value>>>31,exp:(value>>>23)&255,frac:value&8388607}:{})};
`;
return nuc.ui.define({
    id:"fp32", title:"FP32  /  MMIO",
    description:"Write A and B, then issue the command with Start. Advance the physical clock until DONE. Each edge takes 700 game ticks. Unary operations use A.",
    controls:[
        {id:"op",kind:"select",label:"0x118  ·  Command",default:"0",options:ops.map((label,i)=>({label,value:String(i)}))},
        {id:"a",kind:"bits",width:32,label:"0x110  ·  A",default:0x3fc00000,color:"#6fafff"},
        {id:"b",kind:"bits",width:32,label:"0x114  ·  B",default:0x40100000,color:"#b498fc"}
    ],
    presets:[
        ["1.5 + 2.25","0",0x3fc00000,0x40100000],
        ["1 ÷ 3","3",0x3f800000,0x40400000],
        ["−0 + −0","0",0x80000000,0x80000000],
        ["∞ × 0","2",0x7f800000,0],
        ["Exp 0","4",0,0],
        ["Rounding tie","0",0x3f800001,0x33800000]
    ].map(([label,op,a,b])=>({label,values:{op,a,b}})),
    actions:[["start","Start",0],["step","+1",1],["advance","+10",10],["read","Probe",0]]
       .map(([id,label,count])=>({id,label,mode:"simulation",code:"const mode="+JSON.stringify(id)+",count="+count+";\n"+driver})),
    outputs:[
        {id:"pc",label:"Micro PC",kind:"value"},{id:"done",kind:"flag",label:"0x11C  ·  DONE"},
        {id:"number",label:"Result",kind:"value"},{id:"word",label:"0x118  ·  Y",kind:"bits",width:32,color:"#44c6ad"},
        {id:"sign",label:"Sign",kind:"flag"},{id:"exp",label:"Exponent",kind:"bits",width:8,color:"#ecad65"},
        {id:"frac",label:"Fraction",kind:"bits",width:23,color:"#76b4ea"}
    ]
});