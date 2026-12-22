;(function(){
var ctx=$.GetContextPanel();
var HUD=@HUD@,SND=@SND@;
function init(){
 if(!ctx||!ctx.IsValid())return;
 var main=ctx.FindChildTraverse('hud-HA-main');
 if(!main)return;
 var root=ctx;while(root.GetParent&&root.GetParent())root=root.GetParent();
 var hud=root.FindChildTraverse('HudTopLeft');hud=hud?hud.GetParent():root;
 var old=hud.FindChildTraverse('PxHud');if(old)old.DeleteAsync(0);
 var IMG='s2r://panorama/images/tournaments/teams/';
 function el(type,par,id,st,extra){var p=$.CreatePanel(type,par,id,Object.assign({hittest:'false',hittestchildren:'false'},extra||{}));for(var k in st){try{p.style[k]=st[k]}catch(e){}}return p}
 function pic(par,name,x,y,w,h){return el('Image',par,'',{x:x+'px',y:y+'px',width:w+'px',height:h+'px'},{src:IMG+name+'.vsvg',texturewidth:w,textureheight:h,scaling:'stretch-to-fit-preserve-aspect'})}
 var FONT="'Comic Sans MS','Segoe Print','Arial Unicode MS'";
 var box=el('Panel',hud,'PxHud',{width:'100%',height:'100%'});box.visible=HUD;
 var tl=el('Panel',box,'PxTL',{width:'900px',height:'620px',opacity:'0'});
 pic(tl,'@FRAME@',0,0,352,340);
 var full=[],i;
 for(i=0;i<20;i++){var x=8+(i%10)*32,y=338+(i/10|0)*36;pic(tl,'@H0@',x,y,34,30);full.push(el('Panel',tl,'',{x:x+'px',y:y+'px',width:'34px',height:'30px',overflow:'clip'}));pic(full[i],'@H1@',0,0,34,30)}
 var names=['@B0@','@B1@','@B2@','@B3@','@B4@'],mins=['1 m','5 m','5 m','5 m','6 m'],buffs=[];
 for(i=0;i<5;i++){var b=el('Panel',tl,'',{width:'40px',height:'62px',y:'8px'});pic(b,names[i],4,0,32,32);var l=el('Label',b,'',{width:'40px',y:'13px',fontFamily:FONT,fontSize:'15px',fontWeight:'normal',color:'#ffffffdd',textAlign:'center',textShadow:'1px 1px 1px 2.0 #000000'},{text:mins[i]});buffs.push(b)}
 var tip=el('Panel',box,'PxTip',{horizontalAlign:'center',y:'770px',height:'46px',backgroundColor:'#16100de8',borderLeft:'4px solid #d8401c',borderRight:'4px solid #d8401c',opacity:'0',transitionProperty:'opacity',transitionDuration:'0.25s'});
 el('Label',tip,'',{fontFamily:FONT,fontSize:'21px',fontWeight:'bold',color:'#ffffff',margin:'8px 18px 0px 18px',whiteSpace:'nowrap'},{text:'"A horrible chill goes down your spine..."'});
 var ST=[[0,1],[.14,.66],[.35,.25],[.5,.07],[.65,.25],[.86,.66],[1,1]];
 function grad(dir,a){return 'gradient( linear, '+dir+', '+a.map(function(q,i){var c='#5f1412'+('0'+Math.round(q[1]*255).toString(16)).slice(-2);return i==0?'from( '+c+' )':i==a.length-1?'to( '+c+' )':'color-stop( '+q[0]+', '+c+' )'}).join(', ')+' )'}
 var red=el('Panel',box,'PxRed',{width:'100%',height:'100%',opacity:'0'}),hurtAt=-99,hurtP=0,hurtN=0,lastWho='',whoAt=0,killSeen={};
 el('Panel',red,'',{width:'100%',height:'100%',backgroundColor:grad('0% 0%, 0% 100%',ST)});
 el('Panel',red,'',{width:'100%',height:'100%',backgroundColor:grad('0% 0%, 100% 0%',[[0,.36],[.18,0],[.82,0],[1,.36]])});
 var bar=ctx.FindChildTraverse('HealthBar'),round=root.FindChildTraverse('Radar__Round'),teams=root.FindChildTraverse('HudTeamCounter');
 var loc=root.FindChildTraverse('DashboardLabel'),lastHp=-1,lastKey='',wl=root.FindChildTraverse('weapon-selection-list'),feed=root.FindChildTraverse('VisibleNotices'),who=ctx.FindChildrenWithClassTraverse('HudSpecplayer__player-name')[0],n=0,tipOn=0,wasLast=false;
 function cls(p,c){return !!p&&p.IsValid()&&p.BHasClass(c)}
 function strip(p){while(p){if(p.BHasClass('HUD--spec-override'))p.RemoveClass('HUD--spec-override');if(p.BHasClass('HUD--spectating-target'))p.RemoveClass('HUD--spectating-target');p=p.GetParent&&p.GetParent()}}
 function nobar(p){while(p){['DemoControllerMinimal','DemoControllerFull'].forEach(function(c){if(p.BHasClass(c))p.RemoveClass(c)});p=p.GetParent&&p.GetParent()}}
 function alive(side){var a=[];if(!teams)return -1;(function w(p){p.Children().forEach(function(q){if(q.BHasClass('TeamLarge__PlayerCount'))a.push(parseInt(q.text));w(q)})})(teams);return a.length>side?a[side]:-1}
 function tick(){
  if(!ctx.IsValid()||!box.IsValid())return;
  $.Schedule(0.03,tick);n++;
  if(HUD){strip(ctx);if(GameInterfaceAPI.GetSettingString('demo_ui_mode')=='0')nobar(ctx);if(loc&&loc.IsValid())loc.visible=false}
  var hp=Math.round(bar.value/(bar.max||1)*100);
  if(!(hp>=0))hp=0;
  var wn=who&&who.IsValid()?''+who.text:'';
  if(wn===lastWho&&lastHp>0&&hp<lastHp){hurtAt=n;hurtP=hp<=35?.82:hp<=70?.64:.32;hurtN++;if(SND)$.DispatchEvent('CSGOPlaySoundEffect',['UI.StickerDisplay','UI.ShowcaseCoin','UI.ShowcaseKnife'][hurtN%3],'MOUSE')}
  if(wn!==lastWho){hurtAt=-99;whoAt=n}lastWho=wn;
  red.style.opacity=''+(hp>0?Math.max(hp<=20?.08:0,1-Math.pow(1-hurtP*Math.min(1,Math.max(0,1-((n-hurtAt)*.03-.06)/.65)),2.2)):0);
  if(hp!==lastHp){for(var i=0;i<20;i++){var f=Math.max(0,Math.min(1,(hp-i*5)/5));f=f>0?Math.max(.3,f):0;full[i].style.width=Math.round(34*(f<1?f*.8+.1*(f>0):1)/2)*2+'px';full[i].style.opacity=f>0?'1':'0'}lastHp=hp}
  var k=[hp<100&&hp>0,true,cls(main,'HUD--has-armor'),true,cls(main,'HUD--has-helmet')],key=k.join();
  if(key!==lastKey){var c=0;for(var j=0;j<5;j++){buffs[j].visible=k[j];if(k[j]){buffs[j].style.x=(352+6+c*42)+'px';c++}}lastKey=key}
  if(round&&round.IsValid()&&round.actuallayoutwidth>0){var p=round.GetPositionWithinWindow(),q=box.GetPositionWithinWindow(),s=box.actualuiscale_x||1,sx=round.actuallayoutwidth;
   if(isFinite(p.x)){var cx=(p.x-q.x+sx/2)/s,cy=(p.y-q.y+sx/2)/s;tl.style.x=Math.round(cx-170)+'px';tl.style.y=Math.round(cy-164)+'px'}}
  tl.style.opacity=hp>0?'1':'0';
  if(HUD&&n%3==0&&wl&&wl.IsValid())wl.FindChildrenWithClassTraverse('weapon-selection-item-icon-main').forEach(function(q){var r=(q.actuallayoutwidth/(q.actualuiscale_x||1))|0;q.style.transform=r==106||r==110||r==112||r==113?'scale3d(1.1,1.1,1)':'scale3d(0.7,0.7,1)'});
  if(!feed||!feed.IsValid()){feed=root.FindChildTraverse('HudDeathNotice');if(feed){var fv=feed.FindChildTraverse('VisibleNotices');feed=fv}}
  if(feed&&feed.IsValid()&&who){var nm=''+who.text;feed.Children().forEach(function(q,ix){var a=q.FindChildTraverse('Attacker');if(!a)return;var at=''+(a.text||'');if(!at||at.indexOf('{')>=0)at=''+$.Localize('{s:name}',a);var mine=!!nm&&at.indexOf(nm)>=0;if(HUD)q.SetHasClass('DeathNotice_Killer',mine);if(mine){var vq=q.FindChildTraverse('Victim'),vt=vq?''+(vq.text||''):'';if(vq&&(!vt||vt.indexOf('{')>=0))vt=''+$.Localize('{s:name}',vq);var key2=at+'|'+vt;if(!(key2 in killSeen)||n-killSeen[key2]>5){if(SND&&n-whoAt>10)$.DispatchEvent('CSGOPlaySoundEffect','UIPanorama.ItemDropAncient','MOUSE')}killSeen[key2]=n}})}
  if(n%10==0){var ct=alive(0),t=alive(1),me=cls(root,'HUD--team--ct')||anc('HUD--team--ct')?ct:t,last=me===1&&hp>0;if(last&&!wasLast)tipOn=n+170;wasLast=last;tip.style.opacity=last&&n<tipOn?'1':'0'}
  
 }
 function anc(c){var p=ctx;while(p){if(p.BHasClass(c))return true;p=p.GetParent&&p.GetParent()}return false}
 tick();
}
$.Schedule(0.5,function(){try{init()}catch(e){$.Msg('PXHUD error '+e+' '+(e&&e.stack))}});
})();
