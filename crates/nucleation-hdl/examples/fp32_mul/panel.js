const p=__PINS__, fp=!!p.y, sync=__SYNC__;
const text=(id,label,value)=>({id,kind:"text",label,default:value});
const presets=fp?[
    ["Signed product","1.5","-2.5"],
    ["Normalize","1.75","1.5"],
    ["Halfway rounds down","0x3f800003","1.5"],
    ["Halfway rounds up","0x3f800001","1.5"],
    ["Smallest subnormal","0x00000001","1"],
    ["Round up to normal","0x00ffffff","0.5"],
    ["Sticky rounds up","0x00ffffff","0x3b621abc"],
    ["Overflow","0x7f7fffff","2"],
    ["Signed zero","-0","3"],
    ["Invalid product","Infinity","0"],
    ["NaN","0x7fa00001","1"]
]:[["Unit",1,1],["Hidden bits",8388608,8388608],["Maximum",16777215,16777215],["Alternating",11184810,5592405]];
const start=`
    const p=${JSON.stringify(p)},fp=!!p.y;
    const hex=(v,n)=>"0x"+v.toString(16).padStart(n,"0");
    const buf=new ArrayBuffer(4),u=new Uint32Array(buf),f=new Float32Array(buf);
    function encode(x){
        if(!fp)return x;
        const s=x.trim();
        if(/^0x[0-9a-f]{1,8}$/i.test(s))return Number(s)>>>0;
        if(!s||(isNaN(Number(s))&&s!=="NaN")) throw Error("Enter a decimal value or 0x followed by up to eight hex digits");
        f[0]=Number(s);return u[0];
    }
    function val(x){u[0]=x;return f[0];}
    function show(x){return Object.is(x,-0)?"-0":String(x);}
    const a=encode(params.a),b=encode(params.b);
`;
const multiply=timed=>start+`
    const drive=(a,b)=>nuc.sim.sequence({steps:[{pins:p.a,value:a,ticks:0},{pins:p.b,value:b,ticks:0}]});
    const settle=()=>nuc.sim.step_until({quiescent:true,max_ticks:3000});
    const timed=${timed},latency=__FP_LATENCY__,width=__FP_WIDTH__;
    const values=[];
    function sampleUntil(end){
        while(values.length<end){
            const count=Math.min(end-values.length,200);
            const steps=Array.from({length:count},()=>({ticks:1,sample:p.y}));
            const samples=nuc.sim.sequence({steps}).samples;
            if(samples.length!==count)throw Error("Missing output sample");
            for(const row of samples)values.push(row.value);
        }
    }
    let state;
    if(timed){
        drive(0,0);
        if(!settle().met)throw Error("Inputs did not return to idle");
        drive(a,b);
        sampleUntil(width);
        drive(0,0);
        // Sample internal probes before the capture bank releases the operands.
        sampleUntil(364);
    }else{
        drive(a,b);
        state=settle();
    }
    const prod=nuc.sim.read_bus({pins:p.product}).value;
    let y=fp?nuc.sim.read_bus({pins:p.y}).value:prod;
    const sig=x=>(x&8388607)|((x&2139095040)?8388608:0);
    const raw=fp?sig(a)*sig(b):a*b;
    let want=raw,checks=true,probe={};
    if(fp){
        const read=pins=>nuc.sim.read_bus({pins}).value;
        const shift=read(p.shift),window=read(p.window),lost=read(p.lost);
        const sticky=read(p.sticky),divisor=Math.pow(2,shift);
        checks=sticky===Number((shift&lost)!==0)&&window===(Math.floor(2*prod/divisor)%16777216)&&sticky===Number(2*prod%divisor!==0);
        const ea=read(p.eff_a),eb=read(p.eff_b),sum=read(p.sum_exp);
        const ra=(a>>>23)&255,rb=(b>>>23)&255;
        const clz=read(p.clz),em1=read(p.em1);
        const top=Math.floor(prod/8388608);
        checks=checks&&read(p.raw_a)===ra&&read(p.raw_b)===rb&&ea===(ra||1)&&eb===(rb||1)
            &&sum===ea+eb&&read(p.bias)===((sum-152)&1023)
            &&clz===Math.clz32(top)&&em1===((sum-151+((~clz)&31))&1023);
        const sub=em1>=512,tiny=sub&&sum<88,overflow=!sub&&em1>=254;
        const special=ra===255||rb===255,saturate=special||overflow;
        const nan=(special&&!top)||(ra===255&&!!(a&8388607))||(rb===255&&!!(b&8388607));
        const clear=saturate||!top||tiny,hold=clear||!(window&1)||!(sticky||(window&2));
        const flags={sub,tiny,overflow,clear,hold,nan,inhibit:clear||sub,saturate,sign:!nan&&!!((a^b)>>>31)};
        const actual=Object.keys(flags).map(k=>[k,read(p[k])]);
        checks=checks&&shift===(sub?(151-sum)&63:(~clz)&31)&&actual.every(([k,v])=>v===Number(flags[k]));
        probe={controls:actual.filter(([k,v])=>v).map(([k])=>k).join(" · ")||"none",exponents:ea+" + "+eb+" = "+sum,lead:top?String(54-clz):"none",shift,rounding:(window&1)+" / "+sticky,window:hex(window>>>1,6)};
    }
    if(fp){const z=val(a)*val(b);f[0]=z;want=isNaN(z)?2143289344:u[0];}
    let time;
    if(timed){
        sampleUntil(latency+width+12);
        y=values[latency-1];
        const bad=values.findIndex((v,i)=>v!==(i+1>=latency&&i+1<latency+width?want:0));
        state=settle();
        checks=checks&&bad<0;
        time=bad>=0?"Mismatch at "+(bad+1)+" gt":latency+" gt · "+width+" gt window";
        if(!state.met)time+=" · still active";
    }else time=state.ticks_run+" gt"+(state.met?"":" · still active");
    return {...probe,result:fp?show(val(y)):String(y),word:fp?y:y>>>0,raw:hex(prod,12),
        bits:hex(y,fp?8:12),match:state.met&&checks&&y===want&&prod===raw,
        time,
        fields:fp?((y>>>31)+" / "+((y>>>23)&255)+" / "+hex(y&8388607,6)):hex(Math.floor(y/4294967296),4),
        input:hex(a,fp?8:6)+" × "+hex(b,fp?8:6)};
`;
const pulse=start+`
    const latency=__LATENCY__,width=__INTERVAL__;
    const steps=[],set=(a,b)=>{steps.push({pins:p.a,value:a,ticks:0},{pins:p.b,value:b,ticks:0});};
    set(0,0);steps.push({ticks:220,sample:p.product});
    for(let n=0;n<200;n++){
        if(!n)set(a,b);if(n===width)set(0,0);
        steps.push({ticks:1,sample:p.product});
    }
    const values=nuc.sim.sequence({steps}).samples.map(s=>s.value),y=values[latency];
    const bad=values.findIndex((v,t)=>v!==(t>=latency&&t<latency+width?a*b:0));
    return {result:String(y),word:y>>>0,bits:hex(y,12),raw:hex(y,12),match:bad<0,
        input:hex(a,6)+" × "+hex(b,6),fields:hex(Math.floor(y/4294967296),4),
        time:bad<0?latency+" gt · "+width+" gt window":"Mismatch at "+bad+" gt"};
`;
return nuc.ui.define({
    id:"fmul", title:fp?"FMUL   /   Binary32":"MUL24   /   Full product",
    description:sync?"Multiply holds both inputs. Pulse 6 gt checks every output tick. Read at __FP_LATENCY__ gt for __FP_WIDTH__ gt. Space launches __FP_INTERVAL__ gt apart. Enter decimals or 0x words.":fp?"Combinational redstone. Enter decimals or raw 0x words. The circuit settles before readback. Rounding uses nearest, ties to even.":"Unsigned significands. The pulse test checks the complete 48-bit bus every game tick.",
    controls:fp?[text("a","A","1.5"),text("b","B","-2.5")]:["a","b"].map(id=>({id,kind:"bits",width:24,label:id.toUpperCase(),default:16777215})),
    presets:presets.map(([label,a,b])=>({label,values:{a,b}})),
    actions:[{id:"drive",mode:"simulation",label:"Multiply",code:multiply(false)},...fp&&!sync?[]:[{id:"pulse",mode:"simulation",label:"Pulse 6 gt",code:fp?multiply(true):pulse}]],
    outputs:[{id:"result",kind:"value",label:"Physical result"},{id:"bits",kind:"value",label:"Result bits"},
        {id:"word",kind:"bits",width:32,label:fp?"Binary32":"Low 32 bits",color:"#4ad8a1"},
        {id:"fields",kind:"value",label:fp?"Sign / exponent / fraction":"High 16 bits"},
        {id:"match",kind:"flag",label:"Matches reference"},{id:"raw",kind:"value",label:"48-bit significand product"},
        ...fp?[{id:"exponents",kind:"value",label:"Effective exponents"},
            {id:"lead",kind:"value",label:"Highest set product bit (23–47)"},{id:"shift",kind:"value",label:"Right shift (bits)"},{id:"window",kind:"value",label:"Fraction before rounding"},
            {id:"rounding",kind:"value",label:"Guard / sticky"},{id:"controls",kind:"value",label:"Active control lines"}]:[],
        {id:"input",kind:"value",label:"Input words"},{id:"time",kind:"value",label:"Timing"}]
});
