import { isAsrDictionaryEnabled } from './asrDictionary'

export function checkAsrDictionarySettings() {
  const fixture: Parameters<typeof isAsrDictionaryEnabled>[0] = {
    asrProviderType: 'volcengine',
    asrDictionaryEnabled: {},
    qwenLocalUseDictionary: true,
    elevenlabsEnableKeyterms: true
  }
  if (!isAsrDictionaryEnabled(fixture)) {
    throw new Error('Volcengine must enable its dictionary by default')
  }
  fixture.asrDictionaryEnabled = { gemini: true, soniox: false, tencent: true, baidu: true }
  if (!isAsrDictionaryEnabled(fixture, 'gemini') || isAsrDictionaryEnabled(fixture, 'soniox') ||
      !isAsrDictionaryEnabled(fixture, 'tencent') || isAsrDictionaryEnabled(fixture, 'baidu')) {
    throw new Error('Provider dictionary preferences must be independent')
  }
  fixture.qwenLocalUseDictionary = false
  fixture.elevenlabsEnableKeyterms = false
  if (isAsrDictionaryEnabled(fixture, 'qwen-local') || isAsrDictionaryEnabled(fixture, 'elevenlabs')) {
    throw new Error('Legacy disabled preferences must survive')
  }
  fixture.asrDictionaryEnabled = { 'qwen-local': true, elevenlabs: true }
  if (!isAsrDictionaryEnabled(fixture, 'qwen-local') || !isAsrDictionaryEnabled(fixture, 'elevenlabs')) {
    throw new Error('Explicit preferences must override legacy flags')
  }
}
