// The arena deck is a stack of bevelled planes. Use the same metre grid
// and projection as terrain, deployment footprints and the mesh pass.
'use strict';

const Board3D = (() => {
  function backdrop(ctx, view) {
    const {w,h,dpr} = view;
    ctx.setTransform(dpr,0,0,dpr,0,0);
    const bg = ctx.createRadialGradient(.52*w,.43*h,0,.5*w,.45*h,Math.max(w,h)*.65);
    bg.addColorStop(0,'#233341');
    bg.addColorStop(.64,'#101a26');
    bg.addColorStop(1,'#070c14');
    ctx.fillStyle = bg;
    ctx.fillRect(0,0,w,h);
  }
  function draw(ctx, cam, {hw,hd,canvas}, regions) {
    const v = cam.view;
    backdrop(ctx,v);
    const deck = (height, inset, color) => {
      cam.plane(ctx,0,0,0,1,height);
      const w = hw-inset, d = hd-inset, r = 14;
      ctx.beginPath();
      ctx.moveTo(-w+r,-d); ctx.lineTo(w-r,-d);
      ctx.lineTo(w,-d+r); ctx.lineTo(w,d-r);
      ctx.lineTo(w-r,d); ctx.lineTo(-w+r,d);
      ctx.lineTo(-w,d-r); ctx.lineTo(-w,-d+r); ctx.closePath();
      ctx.fillStyle = color;
      ctx.fill();
    };
    ctx.save();
    ctx.shadowColor = '#01040a';
    ctx.shadowBlur = 32*v.dpr;
    deck(-19,4,'#080f17');
    ctx.restore();
    deck(-15,2,'#263343');
    deck(-13,1,'#0e1a26');
    deck(-10,1,'#466278');
    deck(-8,0,'#111b24');
    deck(-3,0,'#293d4a');
    deck(-1,0,'#8798a4');
    deck(0,0,'#354757');
    ctx.save();
    ctx.clip();
    ctx.drawImage(canvas,-hw+5,-hd+5,2*hw-10,2*hd-10);
    ctx.fillStyle = 'rgba(67,103,129,.17)';
    ctx.fillRect(-hw,-hd,2*hw,2*hd);
    for (const step of [10,50]) {
      if (step===10 && v.s < .65) continue;
      ctx.beginPath();
      for (let x=Math.ceil(-hw/step)*step; x<hw; x+=step) {
        ctx.moveTo(x,-hd); ctx.lineTo(x,hd);
      }
      for (let d=Math.ceil(-hd/step)*step; d<hd; d+=step) {
        ctx.moveTo(-hw,d); ctx.lineTo(hw,d);
      }
      ctx.strokeStyle = step===10 ? '#c2e0fa10' : '#c2e0fa22';
      ctx.lineWidth = Math.max(.19,.75/v.s);
      ctx.stroke();
    }
    for (const side of [-1,1]) {
      const team = Sprites.TEAMS[side < 0 ? 1 : 0];
      ctx.fillStyle = '#121e29';
      ctx.fillRect(-hw+9,side*(hd-12)-4,2*hw-18,8);
      ctx.fillRect(side*(hw-12)-4,-hd+9,8,2*hd-18);
      ctx.fillStyle = team.accent;
      for (let x=-hw+25; x<hw-38; x+=40) {
        ctx.fillRect(x,side*(hd-12)-1,26,2);
        ctx.fillRect(x,side*(hd-12)-2,4,4);
      }
      for (let d=-hd+28; d<hd-37; d+=40) {
        ctx.fillStyle = Sprites.TEAMS[d<0?1:0].accent;
        ctx.fillRect(side*(hw-12)-1,d,2,25);
      }
      ctx.fillStyle = '#a3b7c483';
      for (let x=-hw+30;x<hw-20;x+=10) {
        const tick = x%50===0 ? 6 : 3;
        ctx.fillRect(x,side*(hd-22),.9,side*tick);
      }
    }
    ctx.strokeStyle = '#bddeee66';
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.arc(0,0,29,0,2*Math.PI);
    ctx.stroke();
    ctx.setLineDash([7,4]);
    for (const r of regions) {
      const team=Sprites.TEAMS[r.team];
      const x=r.x0/100+2, d=-r.z1/100+2, w=(r.x1-r.x0)/100-4, l=(r.z1-r.z0)/100-4;
      ctx.fillStyle = team.accent+(r.flank?'15':'09');
      ctx.fillRect(x,d,w,l);
      ctx.strokeStyle = team.accent+'b8';
      ctx.lineWidth = Math.max(.4,1.1/v.s);
      ctx.strokeRect(x,d,w,l);
      ctx.fillStyle = team.light;
      for (const a of [0,1]) for (const b of [0,1]) {
        ctx.fillRect(x+a*w,d+b*l,(1-2*a)*11,(1-2*b)*1.5);
        ctx.fillRect(x+a*w,d+b*l,(1-2*a)*1.5,(1-2*b)*11);
      }
    }
    ctx.restore();
  }
  return {backdrop,draw};
})();
