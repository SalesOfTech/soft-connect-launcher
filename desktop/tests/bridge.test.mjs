import { readFileSync } from 'node:fs'
import { runInNewContext } from 'node:vm'
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { setImmediate as tick } from 'node:timers/promises'

const script = readFileSync(new URL('../src-tauri/src/bridge.js', import.meta.url), 'utf8')

function load(invoke, origin = 'https://connect.salesof.tech', frame = false, os = 'windows') {
  const window = new EventTarget()
  window.__TAURI_INTERNALS__ = { invoke(action, { signal, request }) {
    if (action === 'desktop_feature') return invoke(request)
    assert.equal(action, 'desktop_signal')
    return invoke(signal)
  } }
  const platform = os === 'windows' ? 'windows-x86_64' : 'darwin-aarch64'
  runInNewContext(script.replace('__CONNECT_VERSION__', '0.1.3').replace('__CONNECT_PLATFORM__', platform).replace('__CONNECT_OS__', os), {
    window, self: window, top: frame ? {} : window, location: { origin },
    document: { documentElement: { lang: 'ru' } }, navigator: { userAgent: 'test-webview' }, Event, CustomEvent,
  })
  return window
}

test('no native bridge in a frame or on a foreign origin', () => {
  assert.equal(load(null, undefined, true).softDesktop, undefined)
  assert.equal(load(null, 'https://connect.salesof.tech.example').softDesktop, undefined)
  assert.equal(load(null, 'https://connect.salesoftech.com').softDesktop.version, 1)
  assert.equal(load(null, 'https://connect.salesoftech.com').softDesktop.linkHandoff, true)
  assert.equal(load(null, undefined, false, 'macos').softDesktop.linkHandoff, true)
  assert.equal(load(null).softDesktop.platform, 'windows-x86_64')
  assert.equal(load(null, undefined, false, 'macos').softDesktop.platform, 'darwin-aarch64')
  assert.equal(load(null).softDesktop.appVersion, '0.1.3')
})

test('await session status, revoke during pending OS prompt and ignore stale results', async () => {
  const signals = []
  const first = Promise.withResolvers()
  const prompt = Promise.withResolvers()
  const window = load(signal => {
    if (signal.type === 'status') assert.equal(signal.agent, 'test-webview')
    signals.push(signal.type)
    if (signals.length === 1) return first.promise
    return signal.enabled ? prompt.promise : true
  })
  const events = []
  window.addEventListener('connect:desktop-permission', event => events.push(event.detail.enabled))
  const bridge = window.softDesktop
  bridge.setStatus({ staff: true, blocked: false, unread: 2 })
  bridge.setNotifications(true, true)
  await tick()
  assert.deepEqual(signals, ['status'])
  first.resolve(true)
  await tick()
  bridge.setStatus({ staff: false, blocked: true, unread: 0 })
  bridge.setNotifications(false)
  await tick()
  assert.deepEqual(signals, ['status', 'permission', 'status', 'permission'])
  prompt.resolve(true)
  await tick()
  assert.deepEqual(events, [])
})

test('custom delivery is explicit and the previous system request remains the default', async () => {
  for (const os of ['windows', 'macos']) {
    const calls = []
    const window = load(signal => {
      if (signal.type === 'permission') calls.push([signal.enabled, signal.request, signal.custom])
      return signal.type === 'status' || signal.custom
    }, undefined, false, os)
    const results = []
    window.addEventListener('connect:desktop-permission', event => results.push(event.detail.enabled))
    const bridge = window.softDesktop
    assert.equal(bridge.customNoticePermission, true)
    bridge.setStatus({ staff: true, blocked: false, unread: 2 })
    bridge.setNotifications(true, true)
    await tick()
    bridge.setNotifications(true, false, true)
    await tick()
    bridge.setNotifications(false)
    await tick()
    assert.deepEqual(calls, [[true, true, false], [true, false, true], [false, false, false]])
    assert.deepEqual(results, [false, true])
  }
})

test('Windows uses one decision and ignores a late fault after switching to Connect', async () => {
  const pending = Promise.withResolvers()
  let queries = 0
  const window = load(signal => {
    if (signal.type === 'permission' && !signal.custom) {
      if (++queries === 1) throw 'policy'
      return pending.promise
    }
    return signal.type === 'status' || signal.custom
  })
  const results = []
  window.addEventListener('connect:desktop-permission', event => results.push({ ...event.detail }))
  const bridge = window.softDesktop
  bridge.setStatus({ staff: true, blocked: false, unread: 2 })
  bridge.setNotifications(true, true)
  await tick()
  bridge.setNotifications(true, true)
  await tick()
  bridge.setNotifications(true, false, true)
  pending.reject('app')
  await tick()
  assert.equal(queries, 2)
  assert.deepEqual(results, [{ enabled: false, reason: 'policy' }, { enabled: true }])
})

test('Windows only exposes a known reason or numeric stage code for the exact failed request', async () => {
  const decisions = ['W-SETTING-80070005', 'manifest', 'unexpected IPC text', false, true]
  const calls = []
  const window = load(signal => {
    calls.push(signal.type)
    if (signal.type === 'status') return true
    const decision = decisions.shift()
    if (typeof decision === 'string') throw decision
    return decision
  })
  const results = []
  window.addEventListener('connect:desktop-permission', event => results.push(event.detail.reason ?? event.detail.enabled))
  window.softDesktop.setStatus({ staff: true, blocked: false, unread: 0 })
  for (let n = 0; n < 5; n++) {
    window.softDesktop.setNotifications(true, true)
    await tick()
  }
  assert.deepEqual(calls, ['status', ...Array(5).fill('permission')])
  assert.deepEqual(results, ['W-SETTING-80070005', 'manifest', 'session', 'session', true])
})

test('only inbox commands accept bounded plain text on both platforms', async () => {
  for (const os of ['windows', 'macos']) {
    const calls = []
    const bridge = load(request => { calls.push(request); return true }, undefined, false, os).softDesktop
    assert.equal(bridge.supportsNoticePreview, true)
    bridge.setStatus({ staff: true, blocked: false, unread: 2 })
    await tick()
    const preview = { title: '  Test\r\n#1 ', body: 'A\u202eB\t& "C" https://example.invalid/path' }
    bridge.notify({ id: 8, preview, url: 'https://example.invalid', action: 'open' })
    await bridge.customNotice({ id: 9, tone: 'soft', volume: 0, preview })
    bridge.notify({ id: 10, preview: { ...preview, action: 'open' } })
    bridge.notify({ id: 11, preview: { title: ' ', body: 'Text' } })
    bridge.notify({ id: 12, preview: { title: '🎈'.repeat(100), body: '語'.repeat(181) } })
    await bridge.previewNotice({ custom: true, tone: 'short', volume: 20, example: true, preview, id: 99 })
    bridge.incomingCall({ kind: 'direct', id: 13, preview, example: true })
    await tick()
    const clean = { title: 'Test #1', body: 'A B & "C" …' }
    assert.deepEqual(JSON.parse(JSON.stringify(calls.slice(1))), [
      { type: 'notice', id: 8, preview: clean },
      { type: 'banner', id: 9, tone: 'soft', volume: 0, preview: clean },
      { type: 'notice', id: 10 },
      { type: 'notice', id: 11 },
      { type: 'notice', id: 12, preview: { title: '🎈'.repeat(89) + '…', body: '語'.repeat(179) + '…' } },
      { type: 'preview-notice', custom: true, tone: 'short', volume: 20, example: true },
      { type: 'ring', kind: 'direct', id: 13 },
    ])
  }
})

test('Windows opens only its fixed notification settings after session status', async () => {
  const calls = []
  const bridge = load(request => { calls.push(request); return true }).softDesktop
  assert.equal(load(null, undefined, false, 'macos').softDesktop.openNotificationSettings, undefined)
  assert.equal(await bridge.openNotificationSettings(), null)
  assert.deepEqual(calls, [])
  bridge.setStatus({ staff: true, blocked: false, unread: 2 })
  assert.equal(await bridge.openNotificationSettings('https://untrusted.invalid'), true)
  assert.deepEqual(JSON.parse(JSON.stringify(calls.slice(1))), [{ type: 'notification-settings' }])
})

test('download requests are typed, session gated and never forward a path or URL', async () => {
  for (const os of ['windows', 'macos']) {
    const calls = []
    const bridge = load(request => { calls.push(request); return true }, undefined, false, os).softDesktop
    const api = bridge.downloads
    assert.equal(Object.isFrozen(api), true)
    assert.equal(await api.getSettings(), null)
    assert.deepEqual(calls, [])
    bridge.setStatus({ staff: true, blocked: false, unread: 0 })
    await api.getSettings()
    await api.setMode('custom', '/not-forwarded')
    await api.begin({ name: 'file.txt', size: null, path: '/not-forwarded', url: 'https://other.invalid' })
    await api.write({ id: '1', offset: 0, data: 'YWJj', path: '/not-forwarded' })
    await api.finish({ id: '1', size: 3, open: true })
    await api.cancel('2')
    assert.deepEqual(JSON.parse(JSON.stringify(calls.slice(1))), [
      { type: 'getSettings' }, { type: 'setMode', mode: 'custom' },
      { type: 'begin', name: 'file.txt', size: null },
      { type: 'write', id: '1', offset: 0, data: 'YWJj' },
      { type: 'finish', id: '1', size: 3 }, { type: 'cancel', id: '2' },
    ].map(action => ({ type: 'download', action })))
  }
})

test('call dismissal cannot race ahead of delayed banner delivery', async () => {
  const signals = []
  const banner = Promise.withResolvers()
  const { softDesktop } = load(({ type }) => {
    signals.push(type)
    return type === 'ring' ? banner.promise : true
  })
  softDesktop.incomingCall({ id: 1, kind: 'direct' })
  softDesktop.clearIncomingCall()
  await tick()
  assert.deepEqual(signals, ['ring'])
  banner.resolve(true)
  await tick()
  assert.deepEqual(signals, ['ring', 'clear'])
})

test('the v1 bridge exposes only available typed operations and ignores extra banner fields', async () => {
  const calls = []
  const { softDesktop: bridge } = load(request => { calls.push(request); return true })
  assert.equal(bridge.version, 1)
  assert.equal(bridge.appVersion, '0.1.3')
  assert.equal(load(null, undefined, false, 'macos').softDesktop.resources, undefined)
  assert.equal(bridge.invoke, undefined)
  assert.equal(bridge.exec, undefined)
  assert.equal(Object.isFrozen(bridge), true)
  assert.equal(await bridge.resources(), null)
  bridge.setStatus({ staff: true, blocked: false, unread: 2 })
  await bridge.customNotice({ id: 33, tone: 'soft', volume: 70, url: 'https://untrusted.invalid', body: 'private' })
  assert.equal(await bridge.previewNotice({ custom: true, tone: 'soft', volume: 45, id: 33, body: 'private' }), true)
  await bridge.resources()
  await bridge.setAutostart(false)
  assert.deepEqual(JSON.parse(JSON.stringify(calls.slice(1))), [
    { type: 'banner', id: 33, tone: 'soft', volume: 70 }, { type: 'preview-notice', custom: true, tone: 'soft', volume: 45 },
    { type: 'resources' }, { type: 'startup', enabled: false },
  ])
})
