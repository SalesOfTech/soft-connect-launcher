(() => {
  if (self !== top || !['https://connect.salesof.tech', 'https://connect.salesoftech.com'].includes(location.origin)) return
  const agent = navigator.userAgent
  const send = async signal => {
    try {
      return await window.__TAURI_INTERNALS__.invoke('desktop_signal', { signal })
    } catch (reason) {
      // Only a permission decision may return a bounded diagnostic. Never
      // forward a raw IPC error, or use a truthy error for other commands.
      if (signal.type === 'permission' && typeof reason === 'string' &&
          (/^W-(INIT|SENDER|SETTING)-[0-9A-F]{8}$/.test(reason) ||
           ['app', 'system', 'policy', 'manifest', 'unavailable'].includes(reason))) return reason
      return false
    }
  }
  let permissionGeneration = 0
  let status = Promise.resolve(false)
  // Keep the v1 contract stable. Pages probe individual methods, enabling new
  // functionality independently of the web bundle and the shell version.
  const feature = async request => {
    try {
      if (!await status) return null
      return await window.__TAURI_INTERNALS__.invoke('desktop_feature', { request })
    } catch { return null }
  }
  // The host chooses the destination. Never forward a path, URL, headers or
  // credentials supplied by the page. Only the current job can accept bytes.
  const download = action => feature({ type: 'download', action })
  const downloads = Object.freeze({
    getSettings: () => download({ type: 'getSettings' }),
    setMode: mode => download({ type: 'setMode', mode }),
    begin: ({ name, size }) => download({ type: 'begin', name, size }),
    write: ({ id, offset, data }) => download({ type: 'write', id, offset, data }),
    finish: ({ id, size }) => download({ type: 'finish', id, size }),
    cancel: id => download({ type: 'cancel', id }),
  })
  let ring = Promise.resolve()
  let lastBeat = Date.now()
  Object.defineProperty(window, 'softDesktop', {
    value: Object.freeze({
      version: 1,
      downloads,
      linkHandoff: true,
      appVersion: '__CONNECT_VERSION__',
      platform: '__CONNECT_PLATFORM__',
      getAutostart: () => feature({ type: 'startup' }),
      setAutostart: enabled => feature({ type: 'startup', enabled }),
      ...('__CONNECT_OS__' === 'windows' ? {
        resources: () => feature({ type: 'resources' }),
        openNotificationSettings: () => feature({ type: 'notification-settings' }),
      } : {}),
      cursorOverlay: overlay => feature({ type: 'pointers', overlay }),
      customNotice: ({ id, tone, volume }) => feature({ type: 'banner', id, tone, volume }),
      customNoticePermission: true,
      previewSound: ({ tone, volume }) => feature({ type: 'sound', tone, volume }),
      previewNotice: ({ custom, tone, volume }) => feature({ type: 'preview-notice', custom, tone, volume }),
      nativeUpdatePrompt: true,
      setStatus({ blocked, staff, unread }) {
        const now = Date.now()
        const slept = now - lastBeat > 45000
        lastBeat = now
        const lang = (document.documentElement.lang || navigator.language || '').split('-')[0]
        status = status.then(() => send({ type: 'status', blocked: blocked !== false, staff: staff === true, unread, lang, agent }))
        if (slept) window.dispatchEvent(new Event('connect:desktop-wake'))
      },
      setNotifications(enabled, request = false, custom = false) {
        const generation = ++permissionGeneration
        // Do not wait for an OS permission dialog to revoke access on logout.
        void status.then(async ready => {
          if (generation !== permissionGeneration || (!ready && enabled)) return
          const allowed = await send({ type: 'permission', enabled, request, custom, generation })
          if (enabled && generation === permissionGeneration) {
            const detail = { enabled: allowed === true }
            if (!detail.enabled && !custom && window.softDesktop.platform === 'windows-x86_64') {
              detail.reason = typeof allowed === 'string' ? allowed : 'session'
            }
            window.dispatchEvent(new CustomEvent('connect:desktop-permission', { detail }))
          }
        })
      },
      notify({ id }) { void send({ type: 'notice', id }) },
      incomingCall({ id, kind }) { ring = ring.then(() => send({ type: 'ring', id, kind })) },
      clearIncomingCall() { ring = ring.then(() => send({ type: 'clear' })) },
    }),
  })
})()
