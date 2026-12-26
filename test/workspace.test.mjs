import { hello, hostFolder } from './paths.mjs'
import test from 'node:test'
import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { once } from 'node:events'
import { createInterface } from 'node:readline'
import { connect } from 'node:net'
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs'

async function workspace(t, fixture = '') {
  const home = mkdtempSync('/tmp/hn-workspace-')
  const folder = hostFolder(home)
  const ctl = home + '/harnctl'
  writeFileSync(ctl, '#!/usr/bin/env node\nif(process.argv[2]==="--version"){console.log("harnctl 0.1.0 (fixture)");process.exit(0)}\n' + fixture, { mode: 0o700 })
  let child, socket, lines
  async function stop() {
    socket?.destroy()
    if (child?.kill()) await once(child, 'exit')
  }
  t.after(async () => { await stop(); rmSync(home, { recursive:true, force:true }) })
  async function start(workspace = 24134) {
    await stop()
    child = spawn('host/target/debug/harnium-host', ['--workspace', String(workspace)], {
      env:{ ...process.env, HOME:home, PATH:home+":"+process.env.PATH, CODEX_HOME:home+"/.codex", HARNCTL:ctl }, stdio:['ignore','pipe','inherit']
    })
    await once(child.stdout, 'data')
    socket = connect(readFileSync(folder + '/desktop','utf8').trim())
    socket.write(hello)
    lines = createInterface({ input:socket })[Symbol.asyncIterator]()
    return read(m => m.tabs)
  }
  function send(m) { socket.write(JSON.stringify(m)+'\n') }
  async function read(match) {
    for (;;) {
      const m = JSON.parse((await lines.next()).value)
      if (match(m)) return m
      assert.ifError(m.error)
    }
  }
  await start()
  async function crash() {
    socket.destroy()
    child.kill('SIGKILL')
    await once(child, 'exit')
  }
  return { send, read, start, crash, home, folder }
}

test('terminal output cannot imply execution, intervention or unseen messages', {timeout:12000}, async t => {
  const {send, read, home} = await workspace(t, String.raw`
const args = process.argv
const status = args[args.indexOf('--status-socket')+1]
process.stdin.setRawMode(true)
process.stdin.on('data', data => {
  if (data.toString()==='report') {
    require('net').connect(status).end(JSON.stringify({context_window:{used_percentage:54.8},model:{display_name:'Sonnet'},workspace:{current_dir:'/tmp/work'}}))
  } else process.stdout.write(data)
})
process.stdout.write('ready')
`)
  send({op:'observe'})
  async function open(kind) {
    send({op:'new',kind,cwd:home})
    const id = (await read(m=>m.selected)).selected
    await read(m=>m.id===id && m.data?.includes('ready'))
    await read(m=>m.id===id && m.activity)
    return async data => {
      send({op:'input',id,data})
      const {activity} = await read(m=>m.id===id && m.activity)
      assert.doesNotMatch(JSON.stringify(activity), /private (work|request)/)
      return activity
    }
  }
  const write = await open('codex')
  const clear='\x1b[2J\x1b[H'
  const running=await write('\x1b]7;file://localhost/tmp/a%20b\x07\x1b]133;C\x07private work')
  assert.equal(running.directory,'/tmp/a b')
  assert.equal(running.working,undefined)
  const wait=await write('\r\nContinue? [y/N] ')
  assert.equal(wait.waiting,undefined)
  assert.equal(wait.working,undefined)
  const done=await write('y\r\n\x1b]133;D;0\x07done')
  assert.equal(done.working,undefined)
  assert.equal(done.waiting,undefined)
  assert.equal(done.revision,0)
  assert.equal(done.unseen,false)
  assert.equal((await write('\x1b[0m')).revision,done.revision)
  assert.equal((await write('\r\nDo you want to proceed?\r\nEnter to confirm')).waiting,undefined)
  const card=await write(clear+'OpenAI Codex (v0.180.0)\r\nprivate request\r\nGPT-6.3 Astra medium · ~/dev')
  assert.deepEqual([card.version,card.model,card.effort,card.used],['0.180.0','GPT-6.3 Astra','medium',undefined])
  for(const [text,used] of [['72% context left',28],['Context 38% used',38],['Context 84% left',16],['Context 110% used',16],['A question about context 47% used in a long sentence',16]]) {
    assert.equal((await write(clear+text)).used,used)
  }
  const claude=await open('claude')
  await claude('report')
  const report=await claude(clear+'Opus 4.7\r\nContext 12% used\r\nType esc to interrupt the task.')
  assert.deepEqual([report.model,report.directory,report.used,report.working],['Sonnet','/tmp/work',55,undefined])
})

test('shell cwd follows cd without a prompt plugin', {timeout:5000}, async t=>{
  const {send,read}=await workspace(t)
  send({op:'observe'})
  send({op:'new',kind:'zsh',shell:null,cwd:'/'})
  await read(m=>m.error)
  send({op:'new',kind:'zsh',shell:'/bin/sh',cwd:'/'})
  const {selected:id}=await read(m=>m.selected)
  await read(m=>m.activity?.directory==='/')
  send({op:'input',id,data:'cd /tmp && pwd\r'})
  await read(m=>m.activity?.directory===realpathSync('/tmp'))
})

test('Operator persists only the reported reference per workspace', {timeout:6000},async t=>{
  const id=randomUUID()
  const {send,read,start,folder}=await workspace(t,`
const path=process.argv[process.argv.indexOf('--session-socket')+1]
require('net').connect(path).end(JSON.stringify({session_id:'${id}',transcript:'private'}))
process.stdin.resume()
`)
  send({op:'operator',action:'start',kind:'codex',cwd:'/tmp',model:'test-model',effort:'low'})
  await read(m=>m.role?.saved?.resume===id)
  const saved={kind:'codex',cwd:realpathSync('/tmp'),resume:id,model:'test-model',effort:'low'}
  const file=folder+'/operator-24134.json'
  assert.equal(statSync(file).mode&0o777,0o600)
  assert.deepEqual(JSON.parse(readFileSync(file)),saved)
  const restored=await start()
  assert.deepEqual(restored.role.saved,saved)
  assert.deepEqual(restored.role.startsTurn,[])
  assert.deepEqual(JSON.parse(readFileSync(file)),saved)
  assert.equal((await start(24135)).role.saved,null)
})

test('a failed Operator reference write preserves the previous saved identity and guide', {timeout:6000},async t=>{
  const first=randomUUID(), next=randomUUID()
  const {send,read,folder}=await workspace(t,`
const socket=process.argv[process.argv.indexOf('--session-socket')+1]
function report(session_id) { require('net').connect(socket).end(JSON.stringify({session_id})) }
process.stdin.setRawMode(true)
process.stdin.on('data',()=>report('${next}'))
report('${first}')
`)
  send({op:'operator',action:'start',kind:'codex',cwd:'/tmp',clientGuide:'# demo\nTest client'})
  const {role}=await read(m=>m.role?.saved?.resume===first)
  const file=folder+'/operator-24134.json'
  const guide=folder+'/operator-24134.guide.json'
  const before=readFileSync(guide,'utf8')
  renameSync(file,file+'.bak')
  mkdirSync(file)
  send({op:'operator',action:'show'})
  await read(m=>m.selected===role.live.id)
  send({op:'input',id:role.live.id,data:'change'})
  const changed=await read(m=>m.role?.live?.conversation===next)
  assert.deepEqual(changed.role.saved,role.saved)
  assert.equal(readFileSync(guide,'utf8'),before)
  rmSync(file,{recursive:true})
  renameSync(file+'.bak',file)
  send({op:'input',id:role.live.id,data:'retry'})
  await read(m=>m.role?.saved?.resume===next)
  assert.equal(JSON.parse(readFileSync(file)).resume,next)
  assert.equal(JSON.parse(readFileSync(guide)).resume,next)
})

test('saved sessions distinguish missing directories on the host for every harness', async t=>{
  const {send,read,home}=await workspace(t,`
const home=process.env.HOME
const rows=[home,home+'/gone',home+'/harnctl',home+'/gone'].map(path=>({
  id:require('node:crypto').randomUUID(),path,title:'saved work'
}))
console.log(JSON.stringify({result:{rows}}))
`)
  for (const kind of ['codex','claude','antigravity']) {
    send({op:'discover',kind})
    const {rows}=(await read(m=>m.discovery)).discovery
    assert.deepEqual(rows.map(row=>row.directoryAvailable),[true,false,false,false])
    assert.equal(rows[1].path,home+'/gone')
  }
  assert.throws(()=>statSync(home+'/gone'),{code:'ENOENT'})
})

test('history scopes, titles, pagination, excerpts and model cycles', {timeout:10000},async t=>{
  const id=randomUUID()
  const {send,read,home}=await workspace(t,`
const args=process.argv.slice(2)
const id='${id}'
const item=model=>({model,displayName:model,supportedReasoningEfforts:[{reasoningEffort:'high'}]})
let result
if(args.includes('index')){
 if(!args.join(' ').endsWith('--all-projects --cursor abc'))process.exit(1)
 result={rows:[{id,path:'/',title:' ',custom_title:' My  title ',summary:'other',preview:'My title'},{id,path:'/',parent:'other'},{id}],next:'opaque'}
}else if(args.includes('text')){
 result={messages:[
   {user:true,text:'older needle'},
   ...Array.from({length:7},(_,i)=>({user:false,text:'reply '+i})),
   {user:true,text:'x'.repeat(2500)+'latest needle'+'y'.repeat(2500)},
   {user:false,text:'last reply'}
 ],partial:true}
}else if(args.includes('list')){
 result=args.includes('--cursor')?{data:[item('b')]}:{data:[item('a'),{hidden:true}],nextCursor:'next'}
 if(require('fs').existsSync(process.env.HOME+'/cycle'))result.nextCursor='repeat'
}else process.exit(1)
console.log(JSON.stringify({result}))
`)
  send({op:'discover',kind:'codex',cursor:'abc'})
  const {discovery:page}=await read(m=>m.discovery)
  assert.equal(page.next,'opaque')
  assert.equal(page.rows.length,1)
  assert.equal(page.rows[0].title,'My title')
  assert.equal(page.rows[0].sample,'')
  const preview={op:'preview',kind:'claude',id,path:'/',query:'needle'}
  send(preview)
  const {discovery:result}=await read(m=>m.discovery)
  assert.equal(result.partial,true)
  assert.match(result.match,/latest needle/)
  assert.equal(result.lines.length,8)
  assert.equal(result.lines[1].text,'reply 6')
  assert.equal(result.lines.at(-1).text,'reply 0')
  send({...preview,query:''})
  const recent=(await read(m=>m.discovery)).discovery
  assert.equal(recent.lines[0].text,'last reply')
  assert.equal(recent.lines.length,8)
  send({op:'operatorCommand',action:'history',id:'claude',args:[id,'/']})
  const history=(await read(m=>m.result)).result
  assert.deepEqual(history.lines,recent.lines.toReversed())
  assert.equal(result.lines[0].text.length,1802)
  for(const bad of [{id:'invalid'},{path:'relative'}]){
    send({...preview,...bad})
    await read(m=>m.discovery?.failed)
  }
  send({op:'discover',kind:'shell'})
  await read(m=>m.error)
  send({op:'operatorModels'})
  const {catalog}=await read(m=>m.catalog)
  assert.deepEqual(catalog.models.map(m=>m.id),['a','b'])
  assert.deepEqual(catalog.models[0].efforts,['high'])
  writeFileSync(home+'/cycle','')
  send({op:'operatorModels'})
  assert.deepEqual((await read(m=>m.catalog)).catalog.models,[])
})

test('Operator hook and command observations are independent and scoped to one launch', {timeout:8000}, async t=>{
  const {send,read,home}=await workspace(t,`
const socket=process.argv[process.argv.indexOf('--session-socket')+1]
require('net').connect(socket).end(JSON.stringify({context_emitted:false}))
process.stdin.resume()
`)
  async function start(){
    send({op:'operator',action:'start',kind:'codex',cwd:home})
    const initial=(await read(m=>m.role?.live)).role.live
    assert.equal(initial.contextEmitted,null)
    assert.equal(initial.operatorUsed,false)
    const failed=(await read(m=>m.role?.live?.contextEmitted===false)).role.live
    assert.equal(failed.operatorUsed,false)
    return initial.id
  }
  const id=await start()
  send({op:'operatorCommand',action:'list'})
  await read(m=>m.result)
  send({op:'operatorCommand',action:'list',operatorSession:id})
  const observed=(await read(m=>m.role?.live?.operatorUsed)).role.live
  assert.equal(observed.contextEmitted,false)
  await read(m=>m.result)
  send({op:'operator',action:'end',id})
  await read(m=>m.role && !m.role.live)
  const next=await start()
  assert.notEqual(next,id)
  send({op:'operatorCommand',action:'list',operatorSession:id})
  assert.match((await read(m=>m.error)).error,/launch has ended/)
})

test('unseen assistant messages are acknowledged across viewers by exact revision', {timeout:12000}, async t=>{
  const {send,read,home,folder,start}=await workspace(t, String.raw`
const fs=require('fs')
const id=process.argv[process.argv.indexOf('--resume')+1]
const dir=process.env.HOME+'/.gemini/antigravity-cli/brain/'+id+'/.system_generated/logs'
fs.mkdirSync(dir,{recursive:true})
const path=dir+'/transcript_full.jsonl'
let i=0
function record(content){
  fs.appendFileSync(path,JSON.stringify({type:'PLANNER_RESPONSE',step_index:i++,source:'MODEL',status:'DONE',content})+'\n')
}
record('old')
process.stdin.setRawMode(true)
process.stdin.on('data',()=>{record('');record('private reply');process.stdout.write('redraw')})
process.stdout.write('ready')
`)
  send({op:'observe'})
  send({op:'new',kind:'antigravity',cwd:home,resume:randomUUID()})
  const {selected:id}=await read(m=>m.selected)
  await read(m=>m.data?.includes('ready'))
  const other=connect(readFileSync(folder+'/desktop','utf8').trim())
  other.write(hello)
  t.after(()=>other.destroy())
  const lines=createInterface({input:other})[Symbol.asyncIterator]()
  const second=async()=>JSON.parse((await lines.next()).value)
  assert.equal((await second()).tabs[0].activity.unseen,false)
  const write=m=>other.write(JSON.stringify(m)+'\n')
  write({op:'attach',id})
  while((await second()).selected!==id){}
  await new Promise(resolve=>setTimeout(resolve,950))
  for (const revision of [1,2]) {
    send({op:'input',id,data:'x'})
    const message=await read(m=>m.activity?.revision===revision)
    assert.equal(message.activity.unseen,true)
    assert.doesNotMatch(JSON.stringify(message),/private reply/)
  }
  write({op:'seen',id,revision:1})
  write({op:'layout',action:'group',name:'Check',parent:''})
  assert.equal((await read(m=>m.tabs)).tabs[0].activity.unseen,true)
  write({op:'seen',id,revision:2})
  assert.equal((await read(m=>m.activity?.unseen===false)).activity.revision,2)
  const restored=(await start()).tabs[0]
  assert.equal(restored.activity.revision,2)
  assert.equal(restored.activity.unseen,false)
})

test('structured activity survives reconnect and clears independently of acknowledgement', {timeout: 10000}, async t=>{
  const {send,read,home,folder}=await workspace(t,String.raw`
process.stdin.setRawMode(true)
const report = state => process.stdout.write('\x1b]7501;state='+state+'\x07')
process.stdin.on('data',data=>{
  const input=data.toString()
  if (input.includes('7501;?')) report('working')
  if (input==='ask') report('blocked:id=approval:kind=permission')
  if (input==='resolve') report('clear:id=approval')
  if (input==='finish') report('done')
  if (input==='quit') process.exit()
})
process.stdout.write('\x1b]7501;?\x1b\\')
`)
  send({op:'observe'})
  send({op:'new',kind:'claude',cwd:home})
  const {selected:id}=await read(m=>m.selected)
  const input=data=>send({op:'input',id,data})
  const activity=async pred=>(await read(m=>m.id===id && m.activity && pred(m.activity))).activity
  await activity(a=>a.working && !a.waiting)
  input('ask')
  await activity(a=>a.waiting)
  send({op:'seen',id,revision:0})
  const other=connect(readFileSync(folder+'/desktop','utf8').trim())
  other.write(hello)
  t.after(()=>other.destroy())
  const lines=createInterface({input:other})[Symbol.asyncIterator]()
  const current=JSON.parse((await lines.next()).value).tabs[0].activity
  assert.equal(current.waiting,true)
  assert.equal(current.unseen,false)
  input('resolve')
  await activity(a=>!a.waiting && a.working)
  input('finish')
  await activity(a=>a.waiting===false && a.working===false)
  input('ask')
  await activity(a=>a.waiting)
  input('quit')
  const ended=(await read(m=>m.tabs?.some(tab=>tab.id===id && tab.exit===0))).tabs[0]
  assert.equal(ended.activity.waiting,undefined)
  assert.equal(ended.activity.working,undefined)
})

test('restart restores nested workspace, verified resume identity and shell cwd without terminal text', {timeout:15000},async t=>{
  const conversation=randomUUID()
  const {send,read,start,folder,home}=await workspace(t,`
const args=process.argv
const status=args[args.indexOf('--status-socket')+1]
if(args.includes('--resume') && (args[args.indexOf('--resume')+1]!=='${conversation}' || args.includes('--inline')))process.exit(2)
require('net').connect(status).end(JSON.stringify({session_id:'${conversation}'}))
process.stdout.write(args.includes('--resume')?'resumed-ok':'private-output')
process.stdin.resume()
`)
  send({op:'layout',action:'group',name:'Root'})
  const parent=(await read(m=>m.reveal)).reveal
  send({op:'layout',action:'group',name:'Nested',parent})
  const nested=(await read(m=>m.reveal)).reveal
  send({op:'new',kind:'claude',cwd:home,nativeScreen:true,parent:nested})
  const id=(await read(m=>m.selected)).selected
  await read(m=>m.tabs?.[0]?.conversation===conversation)
  send({op:'layout',action:'rename',name:'Named',id})
  send({op:'observe'})
  send({op:'new',kind:'zsh',shell:'/bin/sh',cwd:home,parent})
  const shell=(await read(m=>m.selected)).selected
  send({op:'input',id:shell,data:'cd /tmp && pwd\r'})
  await read(m=>m.id===shell && m.activity?.directory===realpathSync('/tmp'))
  const file=folder+'/workspace-24134.json'
  const state=await start()
  assert.equal(statSync(file).mode&0o777,0o600)
  assert.doesNotMatch(readFileSync(file,'utf8'),/private-output|snapshot|cd \/tmp/)
  assert.deepEqual(state.layout.map(r=>[r.id,r.parent,r.name]),[[parent,'','Root'],[nested,parent,'Nested'],[id,nested,'Named'],[shell,parent,undefined]])
  assert.equal(state.tabs[0].resume,conversation)
  assert.equal(state.tabs[1].cwd,realpathSync('/tmp'))
  send({op:'attach',id})
  await read(m=>m.snapshot?.includes('resumed-ok') || m.data?.includes('resumed-ok'))
  send({op:'close',id})
  await read(m=>m.tabs?.length===1)
  assert.deepEqual((await start()).tabs.map(r=>r.id),[shell])
  assert.deepEqual((await start(24135)).tabs,[])
})

test('empty host has a saved workspace before the first command', async t=>{
  const {folder}=await workspace(t)
  assert.deepEqual(JSON.parse(readFileSync(folder+'/workspace-24134.json')), {layout:[],sessions:[]})
})

test('missing conversation stays visible without starting a replacement', {timeout:6000},async t=>{
  const {send,read,start,home,folder}=await workspace(t,'process.stdin.resume()')
  send({op:'new',kind:'claude',cwd:home})
  const id=(await read(m=>m.selected)).selected
  const resume=randomUUID()
  send({op:'new',kind:'codex',cwd:home,resume})
  const active=(await read(m=>m.selected)).selected
  const state=await start()
  assert.equal(state.tabs[0].id,id)
  assert.match(state.tabs[0].unavailable,/No saved conversation/)
  const {sessions}=JSON.parse(readFileSync(folder+'/workspace-24134.json'))
  const saved=sessions.find(row=>row.id===id)
  assert.equal(saved.exit,-1)
  assert.equal(saved.unavailable,state.tabs[0].unavailable)
  const reopened=sessions.find(row=>row.id===active)
  assert.equal(reopened.exit,null)
  assert.equal(reopened.launch.resume,resume)
  send({op:'attach',id})
  assert.match((await read(m=>m.selected)).snapshot,/No saved conversation/)
})

test('abrupt host exit retains verified Codex identity and unseen revision', {timeout:14000,skip:process.platform!=='darwin'},async t=>{
  const conversation=randomUUID()
  const {send,read,start,crash,home}=await workspace(t,`
const fs=require('fs')
const dir=process.env.HOME+'/.codex/sessions/2026/12/01'
fs.mkdirSync(dir,{recursive:true})
const path=dir+'/rollout-2026-12-01T10-00-00-${conversation}.jsonl'
const fd=fs.openSync(path,'a',0o600)
function append(row){fs.writeSync(fd,JSON.stringify(row)+'\\n')}
if(!fs.statSync(path).size) {
  append({type:'session_meta',payload:{id:'${conversation}'}})
  append({type:'response_item',payload:{type:'message',role:'assistant',id:'msg-1',content:[{type:'output_text',text:'private'}]}})
}
process.stdin.resume()
`)
  send({op:'observe'})
  send({op:'new',kind:'codex',cwd:home})
  const id=(await read(m=>m.selected)).selected
  await read(m=>m.tabs?.[0]?.conversation===conversation)
  await read(m=>m.id===id && m.activity?.unseen)
  await crash()
  const restored=(await start()).tabs[0]
  assert.equal(restored.id,id)
  assert.equal(restored.resume,conversation)
  assert.equal(restored.activity.unseen,true)
  assert.equal(restored.activity.revision,1)
})

test('Operator CLI edits the shared layout and preserves it across restarts', {timeout:12000}, async t=>{
  const {send,read,start,folder,home}=await workspace(t,'process.stdin.resume()')
  send({op:'operator',action:'start',kind:'codex',cwd:home,clientGuide:'# example\nClient summary\n\nClient details'})
  const operatorId=(await read(m=>m.role?.live)).role.live.id
  function command(...args) {
    return spawnSync('host/target/debug/harnium-host',['operator','--session',operatorId,...args],{
      env:{...process.env,HARNIUM_SOCKET:readFileSync(folder+'/desktop','utf8').trim()},
      encoding:'utf8',timeout:2000
    })
  }
  function op(...args) {
    const r=command(...args)
    assert.equal(r.status,0,r.stderr)
    return JSON.parse(r.stdout)
  }
  const help=command('help').stdout
  assert.match(help, /guide /)
  const guide=command('guide')
  assert.equal(guide.status,0,guide.stderr)
  assert.match(guide.stdout,/Harnium Host .+ · protocol 2/)
  for (const kind of ['codex','claude','antigravity']) assert.match(guide.stdout,new RegExp(kind+'  [>=]'))
  assert.match(guide.stdout,/Client details/)
  assert.match(command('guide','example').stdout,/Client details/)
  const ssh=command('guide','ssh')
  assert.equal(ssh.status,0,ssh.stderr)
  assert.equal(ssh.stdout,command('guide','connections').stdout)
  assert.match(ssh.stdout,/authorized_keys/)
  assert.doesNotMatch(ssh.stdout,/Client details/)
  assert.match(command('guide','recovery').stdout,/fresh processes/)
  assert.notEqual(command('guide','ssh','extra').status,0)
  assert.notEqual(command('guide','extra').status,0)
  for (const verb of ['rename','group','move','ungroup']) assert.ok(help.includes(verb+' '))
  send({op:'new',kind:'zsh',shell:'/bin/sh',cwd:home})
  const id=(await read(m=>m.selected)).selected
  const pid=op('list').tabs[0].pid
  assert.equal(op('rename',id,'Session Recovery').item.name,'Session Recovery')
  await read(m=>m.layout?.some(r=>r.id===id && r.name==='Session Recovery'))
  const group=op('group','root','Work',id).id
  const nested=op('group',group,'Nested').id
  op('rename',nested,'Second group')
  op('move',nested,group,id)
  const before=op('list').layout
  assert.deepEqual(before.filter(r=>r.parent===group).map(r=>r.id),[nested,id])
  assert.match(command('move',group,nested).stderr,/inside itself/)
  assert.match(command('move',id,'root',nested).stderr,/Destination changed/)
  assert.match(command('rename',id,'extra','argument').stderr,/operator help/)
  assert.match(command('ungroup',id).stderr,/Unknown group/)
  assert.deepEqual(op('list').layout,before)
  op('ungroup',group)
  op('move',id,'root',nested)
  const state=op('list')
  assert.equal(state.tabs[0].pid,pid)
  assert.deepEqual(state.layout.map(r=>[r.parent,r.name]),[['','Session Recovery'],['','Second group']])
  assert.deepEqual((await start()).layout,state.layout)
  assert.match(command('rename',id,'stale').stderr,/launch has ended/)
})

test('Tailscale discovery is explicit and returns only online peer names and addresses', {timeout:8000}, async t=>{
  const {send,read,home}=await workspace(t)
  const cli=home+'/tailscale'
  const output={BackendState:'Running',Self:{DNSName:'fixture.test.'},Peer:{
    a:{HostName:'work',Online:true,TailscaleIPs:['100.91.0.2'],UserID:'private',OS:'linux'},
    b:{HostName:'other',Online:false,TailscaleIPs:['100.91.0.3']}}}
  writeFileSync(cli, `#!/bin/sh
[ "$*" = "status --json" ] || exit 1
echo '${JSON.stringify(output)}'
`, {mode:0o700})
  const access=spawnSync('host/target/debug/harnium-host',['access','--json'],{
    env:{...process.env,HOME:home,PATH:home+':'+process.env.PATH},encoding:'utf8',timeout:7000
  })
  assert.equal(access.status,0,access.stderr)
  const report=JSON.parse(access.stdout)
  assert.deepEqual(report.tailscale,{state:'Running',dnsName:'fixture.test'})
  assert.equal(report.sshBridgeExecutable,false)
  assert.equal(typeof report.loopbackPort22,'boolean')
  assert.ok(Array.isArray(report.addresses))
  assert.doesNotMatch(access.stdout,/100\.91\.0\.2|UserID/)
  send({op:'tailscale'})
  assert.deepEqual((await read(m=>m.tailscale)).tailscale,{peers:[{name:'work',address:'100.91.0.2'}]})
  writeFileSync(cli, `#!/bin/sh\necho '{"BackendState":"Stopped"}'\n`)
  send({op:'tailscale'})
  const result=(await read(m=>m.tailscale)).tailscale
  assert.deepEqual(result.peers,[])
  assert.match(result.error,/not connected/)
})

test('session commands follow live identity across launch, rename, resume and restart', {timeout:14000}, async t=>{
  const {send, read, start, home, folder} = await workspace(t, `
const {execFileSync}=require('node:child_process')
const query=verb=>JSON.parse(execFileSync(process.env.HARNIUM_CLI,[verb],{encoding:'utf8'}))
const report=()=>require('node:fs').writeFileSync(process.env.HOME+'/'+process.env.HARNIUM_SESSION_ID,
  JSON.stringify({identity:query('whoami'),workspace:query('list'),operator:!!process.env.HARNIUM_SOCKET}))
report()
process.stdin.setRawMode(true)
process.stdin.on('data',report)
`)
  async function report(id, check) {
    for(let i=0;i<100;i++){
      let row
      try { row=JSON.parse(readFileSync(home+'/'+id,'utf8')) } catch {}
      if(row && check(row)) return row
      await new Promise(resolve=>setTimeout(resolve,25))
    }
    assert.fail('Missing live session report for '+id)
  }
  const ids=[]
  for(const kind of ['codex','claude','antigravity']){
    send({op:'new',kind,cwd:home,resume:randomUUID()})
    const id=(await read(m=>m.selected)).selected
    ids.push(id)
    const {identity,workspace,operator}=await report(id,()=>true)
    assert.equal(identity.session.id,id)
    assert.equal(identity.session.kind,kind)
    assert.equal(identity.session.operator,false)
    assert.ok(identity.host)
    assert.equal(identity.protocolVersion,2)
    assert.equal(identity.build.harnctl,'0.1.0 (fixture)')
    assert.deepEqual(identity.build,workspace.build)
    assert.match(identity.build.host,/^\d+\.\d+\.\d+ \(.+\)$/)
    assert.equal(workspace.current,id)
    assert.deepEqual(workspace.sessions.map(s=>s.id),ids)
    assert.equal(operator,false)
  }
  const [id]=ids
  send({op:'layout',action:'rename',id,name:'Fresh name'})
  await read(m=>m.layout?.some(v=>v.name==='Fresh name'))
  send({op:'attach',id})
  await read(m=>m.selected===id)
  send({op:'input',id,data:'x'})
  await report(id,r=>r.identity.session.name==='Fresh name')
  send({op:'operator',action:'start',kind:'codex',cwd:home})
  const operatorId=(await read(m=>m.role?.live)).role.live.id
  const role=await report(operatorId,()=>true)
  assert.equal(role.identity.session.operator,true)
  assert.equal(role.operator,true)
  assert.equal(role.workspace.sessions.length,4)
  rmSync(home+'/'+id)
  await start()
  await report(id,r=>r.identity.session.name==='Fresh name')
  const stale=spawnSync('host/target/debug/harnium-host',['whoami'],{
    env:{HARNIUM_SESSION_ID:operatorId,HARNIUM_WORKSPACE:readFileSync(folder+'/desktop','utf8').trim()},
    encoding:'utf8',timeout:2000
  })
  assert.notEqual(stale.status,0)
  assert.match(stale.stderr,/no longer active/)
})

test('AGY adds a temporary skill only to a resumed conversation', {timeout:10000}, async t=>{
  const sid=randomUUID()
  const {send,read,home}=await workspace(t,`
const fs=require('node:fs')
const args=process.argv.slice(2)
if(args[1]==='acp'){
  require('node:assert/strict').deepEqual(args,['antigravity','acp','session','new','--project',process.cwd()])
  if(fs.existsSync('created'))process.exit(1)
  fs.writeFileSync('created','')
  console.log(JSON.stringify({result:{session_id:'${sid}'}}))
}else{
  fs.writeFileSync(process.env.HARNIUM_SESSION_ID,JSON.stringify(args))
  console.log('native-ready')
  process.stdin.resume()
}
`)
  async function open(options) {
    send({op:'new',kind:'antigravity',cwd:home,...options})
    const id=(await read(m=>m.selected)).selected
    await read(m=>m.id===id && m.data?.includes('native-ready'))
    const args=JSON.parse(readFileSync(home+'/'+id,'utf8'))
    assert.ok(!args.includes('--prompt-interactive'))
    return {id,args}
  }
  for(const options of [{},{resume:randomUUID()}]){
    const {id,args}=await open(options)
    assert.equal(args[args.indexOf('--resume')+1],options.resume??sid)
    assert.equal(args.at(-2),'--')
    assert.match(args.at(-1),/^--add-dir=/)
    const dir=args.at(-1).slice('--add-dir='.length)
    const skill=readFileSync(dir+'/.agents/skills/harnium-workspace/SKILL.md','utf8')
    assert.match(skill,/description: .*whoami.*list/)
    send({op:'close',id})
    await read(m=>m.tabs?.length===0)
    assert.throws(()=>statSync(dir),{code:'ENOENT'})
  }
  const {args}=await open({})
  assert.ok(!args.includes('--resume') && !args.some(a=>a.startsWith('--add-dir=')))
  assert.throws(()=>statSync(home+'/.agents'),{code:'ENOENT'})
})

test('Operator model changes wait for exit and guard the exact live conversation', {timeout:14000}, async t=>{
  const conversation=randomUUID()
  const {send,read,home}=await workspace(t,`
const fs=require('fs')
const args=process.argv.slice(2)
const lock=process.env.HOME+'/active'
fs.writeFileSync(process.env.HOME+'/guide',process.env.HARNCTL_SESSION_CONTEXT)
fs.writeFileSync(lock,'',{flag:'wx'})
fs.appendFileSync(process.env.HOME+'/launches', JSON.stringify(args)+'\\n')
process.on('SIGHUP',()=>setTimeout(()=>{fs.unlinkSync(lock);process.exit(0)},250))
require('net').connect(args[args.indexOf('--session-socket')+1]).end(JSON.stringify({session_id:'${conversation}'}))
process.stdin.resume()
`)
  send({op:'operator',action:'start',kind:'codex',cwd:home,model:'first',effort:'low',clientGuide:'# demo\nFirst guide'})
  const {role}=await read(m=>m.role?.live?.conversation===conversation)
  assert.equal(role.canReplace,true)
  const change={op:'operator',action:'replace',kind:'codex',model:'second',effort:'high',id:role.live.id,resume:conversation}
  for(const invalid of [{id:randomUUID()},{kind:'claude'},{resume:randomUUID()},{model:'--bad'},{clientGuide:'invalid'},{clientGuide:42}]){
    send({...change,...invalid})
    await read(m=>m.roleError)
  }
  send(change)
  await read(m=>m.role?.live?.replacing)
  send(change)
  await read(m=>m.roleError)
  const live=(await read(m=>m.role?.saved?.model==='second')).role.live
  assert.equal(live.resume,conversation)
  assert.equal(live.launchModel,'second')
  assert.equal(live.launchEffort,'high')
  assert.notEqual(live.id,change.id)
  assert.match(readFileSync(home+'/guide','utf8'),/First guide/)
  send({...change,id:live.id,fresh:true,clientGuide:'# demo\nNext guide'})
  const fresh=(await read(m=>m.role?.live?.conversation===conversation && m.role.live.id!==live.id)).role.live
  assert.equal(fresh.resume,null)
  assert.match(readFileSync(home+'/guide','utf8'),/Next guide/)
  const launches=readFileSync(home+'/launches','utf8').trim().split('\n').map(line=>JSON.parse(line))
  assert.equal(launches.length,3)
  assert.equal(launches[1][launches[1].indexOf('--resume')+1],conversation)
  assert.equal(launches[2].includes('--resume'),false)
})
