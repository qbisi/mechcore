// Both burrowers share the pose sampler with the top-down view. Its spine,
// wrists and saw normals are already in local (right, back, up) coordinates.
function burrower(m,p,c,young=false) {
  const sw = typeof SANDWORM_MOTION !== 'undefined' ? SANDWORM_MOTION : null;
  if (!sw) {
    const r = young ? 4 : 7;
    m.cyl(0,0,r*.5,r*2,r*2,r,c.dark);
    m.cone(0,0,r*1.4,r*1.2,r*1.2,r*1.2,c.team);
    return;
  }
  if (p.underground && p.emerge < 0 && p.burrow < 0) {
    for (let i=0; i<9; i++) {
      const a = i*2.4, r = Math.sqrt(i)*2;
      const lift = 1.6+.38*Math.sin(p.walk*.7+i*1.8);
      m.ball(Math.sin(a)*r,Math.cos(a)*r,lift*.4,6,7,lift*2,i%2 ? '#68574c' : '#897568');
    }
    m.box(0,0,3,6,1,.5,c.team);
    return;
  }
  const f = Sprites.sandwormFrame(p);
  m.group(0,0,0,p.turret || 0,0,0,()=>{
  for (let k=0; k<sw.SPINE_COUNT; k++) {
    const i=sw.SPINE+k*sw.SPINE_STRIDE;
    const [x,d,h,X,D,H] = f.slice(i,i+6);
    const dx=X-x, dd=D-d, dh=H-h;
    const r=[3.6,3.9,4.1,4.1,3.8,3.3][k];
    const yaw=Math.atan2(dx,-dd), tilt=Math.atan2(Math.hypot(dx,dd),dh);
    const length = Math.hypot(dx,dd,dh);
    m.rod(x,d,h,X,D,H,r*1.46,c.steel);
    m.group(x,d,h,yaw,tilt,0,()=>{
      if (m.detail && length>5) {
        for (let z=3; z<length-2; z+=1.5) m.cyl(0,0,z,r*1.55,r*1.55,.45,c.dark);
        for (const side of [-1,1]) {
          m.rod(side*r*.8,0,0,side*r*.8,0,length,1,c.black);
          m.rod(side*r*.8,0,0,side*r*.8,0,length*.7,1.4,c.pale);
        }
      }
      m.cyl(0,0,0,r*2,r*2,3.4,c.steel);
      m.cone(0,0,2,r*2.22,r*2.22,2.6,c.pale);
      m.cyl(0,0,-1.5,r*2.05,r*2.05,.75,k%2 ? c.team : c.deep);
      const plates=young ? 4 : 6;
      for (let j=0; j<plates; j++) {
        m.group(0,0,0,j*2*Math.PI/plates,0,0,()=>{
          m.wedge(0,r,.8,young?4.3:3.1,Math.max(5,length*.88),1.45,
            j%3 ? c.white : c.team,0,-1.41);
          if (m.detail) {
            m.box(0,r+.84,.5,1.75,.3,.53,c.dark);
            m.box(0,r+.99,.5,.89,.15,.22,c.hot);
          }
        });
      }
    });
  }
  const [x,d,h,a,b,g]=f.slice(sw.HEAD,sw.HEAD_FWD+3);
  m.group(x,d,h,Math.atan2(a,-b),Math.acos(Math.max(-1,Math.min(1,g))),0,()=>{
    m.ball(0,0,-1.4,11,11,9,c.team);
    m.cyl(0,0,.6,10,10,4,c.dark);
    m.cyl(0,0,2.6,7.3,7.3,1,c.black);
    m.cyl(0,0,3.2,4,4,.7,c.hot);
    const teeth=young ? 8 : 12;
    for(let i=0; i<teeth; i++) {
      m.group(0,0,0,i*2*Math.PI/teeth+f[sw.TOOTH],0,0,()=>{
        m.box(0,5,0,2,1.8,6,c.pale);
        m.cone(0,4,3.9,1.6,1.6,3.3,c.white,0,.32);
      });
    }
  });
  for (let j=0; j<sw.ARM_COUNT; j++) {
    const i=sw.ARMS+j*sw.ARM_STRIDE;
    const [sx,sd,ex,ed,eh,wx,wd,wh,nx,nd,nh]=f.slice(i,i+sw.ARM_STRIDE);
    m.rod(sx,sd,h,ex,ed,eh,2.1,c.pale);
    m.rod(ex,ed,eh,wx,wd,wh,1.9,c.team);
    m.ball(ex,ed,eh,3,3,3,c.steel);
    m.group(wx,wd,wh,Math.atan2(nx,-nd),Math.acos(Math.max(-1,Math.min(1,nh))),0,()=>{
      m.cyl(0,0,0,6.6,6.6,.85,c.steel);
      m.cyl(0,0,0,4.7,4.7,1.1,c.team);
      m.cyl(0,0,0,2.6,2.6,1.35,c.hot);
      if (m.detail) for (let k=0; k<12; k++) {
        const angle=k*Math.PI/6+f[sw.TOOTH]*(j===2?-1:1);
        m.box(3.3*Math.cos(angle),3.3*Math.sin(angle),0,1.5,1,.7,c.white,angle+.4);
      }
    });
  }
  });
}

if (typeof Models3D !== 'undefined') {
  Models3D.unit(23,'sandworm',(m,p,c)=>burrower(m,p,c));
  Models3D.unit(1001,'larva',(m,p,c)=>{
    // Scale about the local origin, preserving the world translation.
    m.group(0,0,0,0,0,0,()=>burrower(m,p,c,true),.52);
  });
}
