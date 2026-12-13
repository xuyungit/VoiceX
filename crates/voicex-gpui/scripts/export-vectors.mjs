// Drive the original tests against an instrumented Web meter. Emit only synthetic data.
import ts from 'typescript'
import { readFileSync, writeFileSync } from 'node:fs'
const load = (name, imports={}) => {
  const text = readFileSync(new URL('../../../src/'+name+'.ts',import.meta.url),'utf8')
  const {outputText} = ts.transpileModule(text,{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2022}})
  const exports={}
  new Function('exports','require',outputText)(exports,id=>imports[id])
  return exports
}
const traces=[],captions=[]
const {RecordingLevelMeter}=load('hud/recordingLevel')
class Recorder extends RecordingLevelMeter {
  constructor(){super();this.log=[];traces.push(this.log)}
  sample(frame,ms){
    const expected=super.sample(frame,ms)
    this.log.push([ms,frame,expected,this.signalUntilMs])
    return expected
  }
}
const checks=load('hud/recordingLevel.spec',{'./recordingLevel':{RecordingLevelMeter:Recorder}})
for(const check of Object.values(checks))check()
const {trimCaptionPunctuation}=load('utils/text')
load('utils/text.spec',{'./text':{trimCaptionPunctuation(text){
  const output=trimCaptionPunctuation(text)
  captions.push([text,output])
  return output
}}}).checkCaptionPunctuation()
writeFileSync(process.argv[2],JSON.stringify({traces,captions}))
console.log(Object.keys(checks).length,'meter cases',traces.flat().length,'samples',captions.length,'captions')
