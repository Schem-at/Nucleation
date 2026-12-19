const p=__PINS__;
const pair=!!p["folded.y"];
return nuc.ui.define({
    id:"mul32",title:"MUL32   /   __TITLE__",
    description:(pair?"Original on the left, folded on the right. ":"")+"Drive the physical inputs together. Timing shows when the output last changed during 240 game ticks, sampled every two ticks.",
    controls:[
        {id:"a",kind:"bits",width:32,label:"A   /   Multiplicand",default:65535,color:"#4fa7ee"},
        {id:"b",kind:"bits",width:32,label:"B   /   Multiplier",default:65535,color:"#de9861"},
        {id:"en",kind:"toggle",label:"Enable output",default:true}
    ],
    presets:[["Carry chain",65535,65535,true],["Negative product",4294967293,7,true],["Booth sign bit",3,3221225472,true],["Wrap to zero",65536,65536,true],["Gate off",4294967295,1,false]].map(([label,a,b,en])=>({label,values:{a,b,en}})),
    actions:[{id:"drive",mode:"simulation",label:"Multiply",code:`
        const p=${JSON.stringify(p)};
        const units=p["folded.y"]?["reference.","folded."]:[""];
        const steps=[];
        for(const unit of units){
            for(const key of ["a","b","en"])steps.push({pins:p[unit+key],value:+params[key],ticks:0});
        }
        for(let t=0;t<=240;t+=2){
            units.forEach((u,i)=>steps.push({ticks:i||!t?0:2,sample:p[u+"y"]}));
        }
        const samples=nuc.sim.sequence({steps}).samples;
        const values=units.map((u,i)=>{
            let word=samples[i].value, last=0;
            for(let j=i+units.length;j<samples.length;j+=units.length){
                if(samples[j].value!==word)last=samples[j].tick-samples[i].tick;
                word=samples[j].value;
            }
            return {word,last:last?last+" gt":"Unchanged"};
        });
        const {word,last}=values[values.length-1];
        const want=params.en?(Math.imul(params.a,params.b)>>>0):0;
        return {word,last,signed:word|0,hex:"0x"+word.toString(16).padStart(8,"0"),ok:values.every(v=>v.word===want),
            ...(values.length===2?{original:values[0].word,baseline:values[0].last}:{})};
    `}],
    outputs:[
        ...(pair?[{id:"original",kind:"bits",width:32,label:"Reference Y",color:"#9daabe"},{id:"baseline",kind:"value",label:"Reference last change"}]:[]),
        {id:"word",kind:"bits",width:32,label:pair?"Folded Y":"Y   /   Physical output",color:"#43c9a2"},
        {id:"last",kind:"value",label:pair?"Folded last change":"Last change"},
        {id:"hex",kind:"value",label:"Hex"},{id:"signed",kind:"value",label:"Signed"},
        {id:"ok",kind:"flag",label:pair?"Both products correct":"Matches reference"}]
});
