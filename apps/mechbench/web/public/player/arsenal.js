// Read-only deployment inventory. Cooldowns are rounds, never combat seconds.
'use strict';
const ArsenalPanel=(()=>{
  function badgeText(label,fallback='?'){
    const text=String(label||'').trim();
    if(!text)return fallback;
    const words=text.split(/[\s_-]+/).filter(Boolean);
    if(words.length>=2)return (words[0][0]+words[1][0]).toUpperCase();
    return text.slice(0,2).toUpperCase();
  }
  function humanize(slug){
    return String(slug).replaceAll('_',' ').replace(/\b\w/g,c=>c.toUpperCase());
  }
  function render(root,data,assets,team,tooltip){
    const skills=Array.isArray(data?.skills)?data.skills:[];
    const equipment=Array.isArray(data?.equipment)?data.equipment:[];
    const safeAssets={
      skills:assets?.skills||{},
      equipment:assets?.equipment||{},
      images:assets?.images||{},
    };
    root.replaceChildren();
    const populated=skills.length>0||equipment.length>0;
    const width=populated?44:0;
    root.style.width=width+'px';
    if(root.parentElement){
      root.parentElement.style.setProperty('--arsenal-width',width+'px');
      root.parentElement.hidden=!populated;
    }
    root.onscroll=()=>{if(tooltip)tooltip.hidden=true;};
    for(const [group,entries] of [['skills',skills],['equipment',equipment]]){
      if(!entries.length)continue;
      const list=document.createElement('section');list.className='arsenal-list '+group;
      list.setAttribute('aria-label',group==='skills'?'Battlefield skills':'Unequipped items');
      for(const entry of entries){
        const asset=safeAssets[group][entry.id];
        const skill=group==='skills';
        const state=skill?(entry.released?'deployed':entry.used?'used':entry.cooldown>0?'cooling':'ready'):'inventory';
        const status=skill?(entry.released?'Deployed this round':entry.used?'Used this round':entry.cooldown>0?`Cooldown: ${entry.cooldown} rounds`:'Available'):
          "Unequipped";
        const name=asset?.name||(entry.kind?humanize(entry.kind):String(entry.id));
        const card=document.createElement('button');card.type='button';card.className='arsenal-card '+state;
        card.dataset[skill?'skillId':'equipmentId']=String(entry.id);
        card.setAttribute('aria-label',`${name}: ${status}`);
        if(asset?.icon&&safeAssets.images[asset.icon]){
          const icon=document.createElement('img');icon.src=safeAssets.images[asset.icon];icon.alt='';icon.draggable=false;card.append(icon);
        }else{
          const fallback=document.createElement('span');
          fallback.className='arsenal-fallback-badge';
          fallback.textContent=badgeText(asset?.name||entry.kind,skill?'SK':'EQ');
          card.append(fallback);
        }
        const label=skill?(state==='cooling'?String(entry.cooldown):entry.released||entry.used?'✓':''):'';
        if(label){const badge=document.createElement('span');badge.className='arsenal-badge';badge.textContent=label;card.append(badge);}
        const hide=()=>{if(tooltip)tooltip.hidden=true;};
        const show=()=>{
          if(!tooltip)return;
          tooltip.replaceChildren();
          const title=document.createElement('b');title.textContent=name;
          const detail=document.createElement('p');detail.textContent=status;
          const effect=document.createElement('p');effect.textContent=asset?.effect||'Description unavailable';
          tooltip.append(title,detail,effect);tooltip.hidden=false;
          const r=card.getBoundingClientRect(),box=tooltip.getBoundingClientRect();
          const x=team===0?r.right+10:r.left-box.width-10;
          tooltip.style.left=Math.max(8,Math.min(window.innerWidth-box.width-8,x))+'px';
          tooltip.style.top=Math.max(8,Math.min(window.innerHeight-box.height-8,r.top))+'px';
        };
        card.addEventListener('pointerenter',show);card.addEventListener('pointerleave',hide);
        card.addEventListener('focus',show);card.addEventListener('blur',hide);
        list.append(card);
      }
      root.append(list);
    }
  }
  return {render};
})();
