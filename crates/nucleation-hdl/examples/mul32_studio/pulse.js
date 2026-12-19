// Capture every game tick, including the input and the quiet tail. This
// panel also works on Studio servers predating the sim.pulse analyser.
const p = __PINS__;
const banks={};
for(const row of __PROBES__){
    const [tag]=row;
    const parts=tag.split("_");
    const bank=parts[0]==="pp"?"Booth "+parts[1]:
        parts[0]==="cpa"?(parts[2]==="2"?"Carry adder · parity":"Carry adder · sum"):
        parts[0]==="y"?"Y":parts[0].toUpperCase()+" "+parts[1]+" · "+parts[3];
    (banks[bank] ||= []).push(row);
}
return nuc.ui.define({
    id:"mul32",title:"MUL32   /   Pulse lab",
    description:"A, B and enable launch together for 6 game ticks. Y should rise at 150 and clear at 156. Burst launches five words without a gap.",
    controls:[
        {id:"a",kind:"bits",width:32,label:"A   /   Multiplicand",default:3,color:"#4fa7ee"},
        {id:"b",kind:"bits",width:32,label:"B   /   Multiplier",default:7,color:"#de9861"},
        {id:"en",kind:"toggle",label:"Enable first result",default:true},
        {id:"bank",kind:"select",label:"Trace stage",default:"Booth 0",options:Object.keys(banks).map(value=>({label:value,value}))}
    ],
    presets:[["Unit pulse",1,1,true],["Carry chain",65535,65535,true],["All output bits",4294967295,1,true],["Bit 31",1,2147483648,true],["Sign correction",3,3221225472,true],["Wrap to zero",65536,65536,true],["Gate off",4294967295,1,false]].map(([label,a,b,en])=>({label,values:{a,b,en}})),
    actions:[...["drive","burst"].map(id=>({id,mode:"simulation",label:id==="drive"?"6 gt pulse":"Burst × 5",code:`
        const p=${JSON.stringify(p)};
        const frames=[[params.a,params.b,+params.en]];
        if(${id==="burst"})frames.push([65535,65535,1],[3,7,0],[1,4294967295,1],[3,7,1]);
        const words=frames.map(([a,b,en])=>en?Math.imul(a,b)>>>0:0);
        const steps=[];
        function set(a,b,en){
            for(const [key,value] of [["a",a],["b",b],["en",en]])steps.push({pins:p[key],value,ticks:0});
        }
        set(0,0,0);
        steps.push({ticks:170,sample:p.y});
        for(let n=0;n<204;n++){
            if(n%6===0&&n<=frames.length*6)set(...(frames[n/6]||[0,0,0]));
            steps.push({ticks:1,sample:p.y});
        }
        const samples=nuc.sim.sequence({steps}).samples.map(s=>s.value);
        const hex=x=>"0x"+(x>>>0).toString(16).padStart(8,"0");
        let mismatch=0,missing=0,seen=0,first=-1,edges=[];
        for(let n=0;n<samples.length;n++){
            const i=Math.floor((n-150)/6),want=words[i]||0,v=samples[n];
            if(n&&samples[n-1]!==v)edges.push(n+" "+hex(v));
            if(v!==want&&first<0)first=n;
            mismatch|=v^want;
            if(i>=0&&i<words.length){
                seen|=v;
                if(n%6===5){missing|=want&~seen;seen=0;}
            }
        }
        const y=samples[150];
        let lo=Infinity,hi=-1,split=0,width=0;
        for(let bit=0;bit<32;bit++){
            const m=1<<bit;
            let rises=0,total=0;
            for(let n=0;n<samples.length;n++){
                if(samples[n]&m){
                    total++;
                    if(!(samples[n-1]&m)){
                        if(!rises&&words[0]&m){lo=Math.min(n,lo);hi=Math.max(n,hi);}
                        rises++;
                    }
                }
            }
            if(frames.length===1&&rises>1)split|=m;
            if(total!==6*words.filter(w=>w&m).length)width|=m;
        }
        return {stage:"Output bus",location:"",word:y,want:words[0],ok:first<0,skew:hi<0?"No active first word":(hi-lo)+" gt",
            first:first<0?"All 205 samples match":first+" gt",trace:edges.slice(0,8).join("  ·  ")||"Quiet",
            fault:hex(mismatch),missing:hex(missing),width:hex(width),split:frames.length===1?hex(split):"Burst"};
    `})),{id:"trace",mode:"simulation",label:"Trace stage",code:`
        const p=${JSON.stringify(p)},bank=${JSON.stringify(banks)}[params.bank];
        const sample=bank.map(r=>r[1]),steps=[];
        function drive(on){
            for(const key of ["a","b","en"])steps.push({pins:p[key],value:on?+params[key]:0,ticks:0});
        }
        drive(false);steps.push({ticks:180,sample});
        drive(true);steps.push({ticks:180,sample});
        drive(false);steps.push({ticks:180,sample});
        for(let n=0;n<180;n++){
            if(n===0||n===6)drive(n===0);
            steps.push({ticks:1,sample});
        }
        const [base,ref,...trace]=nuc.sim.sequence({steps}).samples.map(v=>v.value);
        let mismatch=0,first=-1,location="",min=Infinity,max=-Infinity,
            missing=0,split=0,width=0,seen=0,early=Infinity,late=-1;
        const hex=x=>"0x"+(x>>>0).toString(16).padStart(8,"0");
        bank.forEach(([tag,pin,t],i)=>{
            let rises=0,total=0;
            const mask=1<<i,active=(base^ref)&mask;
            for(let n=0;n<trace.length;n++){
                const bit=(trace[n]^base)&mask;
                if(bit){
                    total++;
                    if(!n||!((trace[n-1]^base)&mask)){
                        if(!rises&&active){min=Math.min(min,n-t);max=Math.max(max,n-t);}
                        rises++;
                    }
                    early=Math.min(early,n);late=Math.max(late,n);
                }
                if(bit!==(n>=t&&n<t+6?active:0)){
                    mismatch|=mask;
                    if(first<0||n<first){first=n;location=tag+" @ "+pin.join(", ");}
                }
            }
            if(active&&!rises)missing|=mask;
            if(rises>1)split|=mask;
            if(total!==(active?6:0))width|=mask;
            if(rises)seen|=mask;
        });
        return {ok:first<0,word:(base^seen)>>>0,want:ref,stage:params.bank+" · "+bank.length+" probes",
            first:first<0?"All 181 samples match":first+" gt",location:location||"No failing probe",
            trace:late<0?"Quiet":"First active "+early+" gt · last active "+late+" gt",
            skew:max<min?"No expected edges":(max-min)+" gt",fault:hex(mismatch),
            missing:hex(missing),width:hex(width),split:hex(split)};
    `}],
    outputs:[
        {id:"stage",kind:"value",label:"Capture"}, {id:"location",kind:"value",label:"First failing probe"},
        {id:"ok",kind:"flag",label:"Every game tick matches"},
        {id:"word",kind:"bits",width:32,label:"Observed   /   Y at 150 gt or stage activity",color:"#43c9a2"},
        {id:"want",kind:"bits",width:32,label:"Expected   /   Y or held stage",color:"#9daabe"},
        {id:"first",kind:"value",label:"First mismatch"},
        {id:"trace",kind:"value",label:"Physical transitions   /   gt"},
        {id:"skew",kind:"value",label:"Skew relative to schedule"},
        {id:"fault",kind:"value",label:"Mismatched lanes"},
        {id:"missing",kind:"value",label:"Missing in window"},
        {id:"width",kind:"value",label:"Incorrect total high time"},
        {id:"split",kind:"value",label:"Split pulses"}]
});
