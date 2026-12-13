// Bundle a copy of the checked Web build. Only the IPC boundary is simulated.
import { build } from 'vite'
import { readFileSync, writeFileSync } from 'node:fs'
import { resolve, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'
const root = resolve(dirname(fileURLToPath(import.meta.url)), '../../..')
const read = path => readFileSync(resolve(root, path), 'utf8')
const replay = JSON.parse(read('crates/voicex-gpui/fixtures/replay.json'))
const html = read('dist/src/hud/index.html')
const entry = html.match(/src="\/(assets\/hud-[^"]+\.js)"/)[1]
const css = read('dist/' + html.match(/href="\/(assets\/hud-[^"]+\.css)"/)[1])
const [result] = await build({ configFile:false, publicDir:false,build:{write:false,minify:false,
  lib:{entry:resolve(root,'dist',entry),name:'Hud',formats:['iife']}} })
function install(data) {
  const callbacks = new Map(), listeners = new Map()
  let next=0
  const emit=(event,payload)=>{
    for(const [id,l] of listeners) if(l.event===event)callbacks.get(l.handler)({id,event,payload})
  }
  window.__TAURI_EVENT_PLUGIN_INTERNALS__={unregisterListener(){}}
  window.__TAURI_INTERNALS__={
    transformCallback(cb){callbacks.set(++next,cb);return next},
    unregisterCallback(id){callbacks.delete(id)},
    async invoke(name,args){
      switch(name){
        case 'get_settings':return {hudTransparent:true}
        case 'get_resolved_ui_locale':return 'zh-CN'
        case 'plugin:event|listen':listeners.set(++next,args);return next
        case 'plugin:event|unlisten':return listeners.delete(args.eventId)
        case 'hud_ready':setTimeout(run,750);return
        default:throw Error(name)
      }
    }
  }
  function run(){
    const frames=[],events=[],start=performance.now(), capsule=document.getElementById('hudCapsule')
    let cue,mode,i=0,ms=0,finished=false
    function update(){
      while(i<data.events.length&&data.events[i][0]<=ms){
        const [time,kind,committed,pending]=data.events[i++]
        events.push([time,performance.now()-start,kind])
        cue=kind
        if(['stream','batch','caption','compact_read'].includes(kind)&&mode!==kind){
          mode=kind
          emit('state:hud_presentation',{mode})
          if(mode==='stream'||mode==='batch'){
            emit('state:recording_style',{style:'push_to_talk'})
            emit('asr:event',{text:'',clear:true})
          }else emit('state:reading',{phase:'speaking',kind:'read',source:'selection'})
        }
        if(kind==='stream')emit('asr:event',{text:committed+pending,committedLength:committed.length,isFinal:false})
        if(kind==='caption')emit('state:caption',{text:committed})
        if(kind==='refining')emit('state:recognizing',{is_recognizing:true,stage:'refining'})
        if(kind==='error')emit('state:error',{message:committed})
      }
      const db=data.levels[ms/data.step%data.levels.length],level=10**(db/20)
      if(cue==='compact_read')emit('state:audio_level',{level})
      if(cue==='stream'||cue==='batch')emit('state:audio_level',{level,intervalMs:data.step,bands:data.offsets.map(o=>db+o)})
      ms+=data.step
      if(ms<data.duration)setTimeout(update,Math.max(0,start+ms-performance.now()))
      else setTimeout(()=>{emit('hud:exit',{});setTimeout(()=>{finished=true;report()},270)},data.step)
    }
    function frame(){
      if(finished)return
      const rect=capsule.getBoundingClientRect()
      frames.push([performance.now()-start,Number(getComputedStyle(capsule).opacity),rect.width,rect.height,cue])
      requestAnimationFrame(frame)
    }
    function report(){
      const result=JSON.stringify({ua:navigator.userAgent,viewport:[innerWidth,innerHeight,devicePixelRatio],events,frames})
      if(window.webkit?.messageHandlers?.result)window.webkit.messageHandlers.result.postMessage(result)
      else if(window.chrome?.webview)window.chrome.webview.postMessage(result)
      else console.log(result)
    }
    update()
    requestAnimationFrame(frame)
  }
}
const page=html.replace(/<script .*?><\/script>|<link [^>]+>/g,'')
 .replace('</head>',()=>'<style>'+css+'</style></head>')
 .replace('</body>',()=>'<script>('+install.toString()+')('+JSON.stringify(replay)+');\n'+result.output[0].code+'\n</script></body>')
writeFileSync(resolve(root,'.local-notes/phase0/baseline/hud.html'),page)
