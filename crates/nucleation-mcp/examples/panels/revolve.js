// Use exec in an empty schematic workspace. The panel owns one replaceable model.
const panel = {
  id: "revolve", title: "Saturn V   /   Revolve",
  description: "Turn a radius profile around an axis. Toggle smooth fitting to compare blocks with slabs and stairs.",
  controls: [
    {id:"part", label:"Profile", kind:"select", default:"bell", options:[
      {value:"bell", label:"F-1 engine bell"}, {value:"adapter", label:"Stage adapter"},
      {value:"module", label:"Command module"}
    ]},
    {id:"radius", label:"Base radius", kind:"range", min:6, max:24, step:0.25, default:15},
    {id:"length", label:"Height", kind:"range", min:15, max:64, default:36},
    {id:"wall", label:"Wall thickness (0 fills the part)", kind:"range", min:0, max:5, default:2},
    {id:"tilt", label:"Axis tilt in degrees", kind:"range", min:-90, max:90, default:0},
    {id:"smooth", label:"Fit slabs and stairs",kind:"toggle",default:true}
  ],
  presets: [
    {label:"Bell",values:{part:"bell",radius:15,length:36,wall:2,tilt:0,smooth:true}},
    {label:"Adapter",values:{part:"adapter",radius:13.25,length:28,wall:2,tilt:0,smooth:true}},
    {label:"Capsule",values:{part:"module",radius:19,length:31,wall:0,tilt:0,smooth:true}}
  ],
  actions:[{id:"turn",label:"Revolve profile",mode:"build",code:`
    const {part,radius,length,wall,tilt,smooth}=params;
    const profiles={
      bell:[[0,1],[.04,1.03],[.08,.98],[.33,.85],[.60,.64],[.76,.50],[.82,.49],[.96,.80],[1,.8]],
      adapter:[[0,1],[.09,1],[.11,1.04],[.14,1],[.73,.65],[.77,.68],[.8,.65],[1,.65]],
      module:[[0,1],[.04,1.02],[.1,1],[.8,.32],[.9,.24],[.94,.17],[1,.17]]
    };
    const profile=profiles[part].map(([h,r])=>[h*length,r*radius]);
    const angle=tilt*Math.PI/180,axis=[Math.sin(angle),Math.cos(angle),0];
    const family=part==="bell"?"polished_deepslate":"smooth_quartz";
    const palette=[family,family+"_stairs",family+"_slab"];
    const result=nuc.building.shape({shape:"revolve",center:axis.map(n=>-n*length/2),
      axis,profile,hollow:wall,smooth,palette});
    return result.fitted;
  `}],
  outputs:["full","slabs","stairs"].map(id=>({id,kind:"value",label:id==="full"?"Full blocks":id==="slabs"?"Slabs":"Stairs"}))
};
nuc.ui.define(panel);
return nuc.ui.build({id:panel.id,action:"turn"});
