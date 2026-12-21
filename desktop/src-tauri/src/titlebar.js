(() => {
  if (self !== top || !['https://connect.salesof.tech', 'https://connect.salesoftech.com'].includes(location.origin)) return
  const mac = __CONNECT_MAC__
  const labels = __CONNECT_LABELS__
  const command = async action => {
    try {
      return await window.__TAURI_INTERNALS__.invoke('desktop_signal', { signal: { type: 'frame', action } })
    } catch { return false }
  }
  async function attach() {
    if (!document.body || document.querySelector('connect-titlebar')) return
    const host = document.createElement('connect-titlebar')
    host.setAttribute('role', 'group')
    host.setAttribute('aria-label', 'SOFT.Connect')
    const root = host.attachShadow({ mode: 'open' })
    const style = document.createElement('style')
    // Reserve room above the app, including its non-React login, search and drawer layers.
    style.textContent = `
      html[data-connect-frame] { --connect-bar: 34px; --connect-view: calc(100dvh - var(--connect-bar)); }
      html[data-connect-frame] body { padding-top: var(--connect-bar) !important; background: var(--background, Canvas); }
      html[data-connect-frame] :is(.app-shell, .min-h-screen, .min-h-dvh) { min-height: var(--connect-view); }
      html[data-connect-frame] .layout-shell { height: calc(var(--connect-view) - 65px); }
      html[data-connect-frame].calls-stage-expanded .layout-shell,
      html[data-connect-frame] .calls-stage-expanded .layout-shell,
      html[data-connect-frame] .calls-invite-room { height: var(--connect-view); }
      html[data-connect-frame] :is(.mobile-navigation-content,.global-search-drawer-content,.global-search-drawer) {
        height: var(--connect-view) !important; max-height: var(--connect-view) !important;
      }
      html[data-connect-frame] :is(.global-search-drawer-content,.mobile-navigation-content) { margin-top: var(--connect-bar); }
      html[data-connect-frame] .ticket-aux-drawer { height: calc(var(--connect-view) - 16px); margin-top: calc(var(--connect-bar) + 8px); }
      html[data-connect-frame] .call-meeting-dialog { max-height: calc(var(--connect-view) - 32px); }
      html[data-connect-frame] .fixed.top-3 { top: calc(var(--connect-bar) + 12px); }
      @media print { connect-titlebar { display: none !important } html[data-connect-frame] { --connect-bar: 0px } }
    `
    const skin = document.createElement('style')
    skin.textContent = `
      :host { position: fixed; top: 0; left: 0; right: 0; height: var(--connect-bar); z-index: 2147483647;
        display: block; color: var(--foreground, CanvasText); background: var(--background, Canvas);
        user-select: none; -webkit-user-select: none; cursor: default; }
      header { height: 100%; display: flex; align-items: center; box-sizing: border-box;
        font: 500 12px/1 -apple-system, "Segoe UI", system-ui, sans-serif; letter-spacing: .01em; }
      .name { pointer-events: none; display: flex; gap: 8px; align-items: center; opacity: .8; }
      :host([inactive]) .name { opacity: .56 }
      nav { display: flex; height: 100%; align-items: center; }
      button { -webkit-appearance: none; appearance: none; display: grid; place-items: center;
        border: 0; padding: 0; background: transparent; height: 100%; color: inherit; }
      button:focus-visible { outline: 2px solid var(--accent, #0084ff); outline-offset: -2px; }
      svg { pointer-events: none; width: 12px; height: 12px; stroke: currentColor; fill: none; }
      .win { padding-left: 13px; justify-content: space-between; }
      .win button { width: 46px; }
      .win button:hover { background: color-mix(in srgb, currentColor 9%, transparent); }
      .win button:active { background: color-mix(in srgb, currentColor 16%, transparent); }
      .win [data-op=hide]:hover { color: white; background: #c42b1c; }
      .mac { justify-content: center; font-weight: 600; font-size: 13px; }
      .mac nav { position: absolute; left: 10px; }
      .mac button { width: 20px; position: relative; }
      .mac button::before { content: ''; width: 12px; height: 12px; box-sizing: border-box; border-radius: 50%;
        background: var(--dot); box-shadow: inset 0 0 0 .5px #0002; }
      .mac [data-op=hide] { --dot: #ff5f57; }
      .mac [data-op=minimize] { --dot: #febc2e; }
      .mac [data-op=fullscreen] { --dot: #28c840; }
      .mac svg { opacity: 0; position: absolute; color: #000a; width: 8px; height: 8px; stroke-width: 1.8; }
      .mac nav:hover svg, .mac nav:focus-within svg { opacity: 1; }
      .mac button:active::before { filter: brightness(.82); }
      .mac button:disabled::before { background: #96969a; }
      .mac nav button:disabled svg { display: none; }
      .mac button:focus-visible { outline-offset: -1px; border-radius: 6px; }
      :host([inactive]) .mac nav:not(:hover) button::before { background: #96969a; }
    `
    const bar = document.createElement('header')
    bar.className = mac ? 'mac' : 'win'
    const brand = document.createElement('span')
    brand.className = 'name'
    brand.append('SOFT.Connect')
    const group = document.createElement('nav')
    bar.append(brand, group)
    const icons = {
      minimize: 'M1 6h10', hide: 'M1 1l10 10M1 11L11 1',
      maximize: 'M1.5 1.5h9v9h-9z', restore: 'M3.5 3.5v-2h7v7h-2M1.5 3.5h7v7h-7z',
      fullscreen: 'M1 7V1h6M5 11h6V5', exitFullscreen: 'M1 5h4V1M7 11V7h4',
    }
    let expanded = false
    const buttons = new Map()
    const update = () => {
      const lang = (document.documentElement.lang || navigator.language || '').split('-')[0]
      const dict = labels[lang] || labels.en
      for (const [action, button] of buttons) {
        const name = expanded && action === 'maximize' ? 'restore'
          : expanded && action === 'fullscreen' ? 'exitFullscreen' : action
        button.title = dict[name]
        button.setAttribute('aria-label', dict[name])
        if (action === 'fullscreen') {
          button.setAttribute('aria-keyshortcuts', 'Control+Meta+F')
          button.setAttribute('aria-pressed', String(expanded))
          button.title += ' (⌃⌘F)'
        }
        if (mac && action === 'minimize') button.disabled = expanded
        button.querySelector('path').setAttribute('d', icons[name])
      }
      host.toggleAttribute('inactive', !document.hasFocus())
    }
    let generation = 0
    const refresh = async () => {
      const seq = ++generation
      const value = await command(mac ? 'full' : 'maximized')
      if (seq !== generation) return
      expanded = value === true
      update()
    }
    for (const action of mac ? ['hide', 'minimize', 'fullscreen'] : ['minimize', 'maximize', 'hide']) {
      const button = document.createElement('button')
      button.type = 'button'
      button.dataset.op = action
      const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg')
      svg.setAttribute('viewBox', '0 0 12 12')
      svg.setAttribute('aria-hidden', 'true')
      svg.appendChild(document.createElementNS(svg.namespaceURI, 'path'))
      button.appendChild(svg)
      button.addEventListener('click', () => void command(action).then(() => {
        void refresh()
        if (action === 'fullscreen') syncAfterTransition()
      }))
      buttons.set(action, button)
      group.append(button)
    }
    bar.addEventListener('mousedown', event => {
      if (event.button !== 0 || event.target !== bar || (mac && expanded)) return
      event.preventDefault()
      if (event.detail === 2) void command('maximize').then(refresh)
      else if (event.detail === 1) void command('drag')
    })
    update()
    root.append(skin, bar)
    document.head.append(style)
    document.documentElement.dataset.connectFrame = mac ? 'mac' : 'win'
    document.body.prepend(host)
    // Keep the OS frame if the host page blocks styles or the IPC bridge fails.
    if (host.offsetHeight !== 34 || !(await command('ready'))) {
      host.remove()
      style.remove()
      delete document.documentElement.dataset.connectFrame
      return
    }
    new MutationObserver(update).observe(document.documentElement, { attributes: true, attributeFilter: ['lang'] })
    window.addEventListener('focus', refresh)
    window.addEventListener('blur', update)
    // macOS may report the previous state during the Spaces animation.
    let frame, transitionTimer
    function syncAfterTransition() {
      clearTimeout(transitionTimer)
      transitionTimer = setTimeout(refresh, 550)
    }
    window.addEventListener('resize', () => {
      cancelAnimationFrame(frame)
      frame = requestAnimationFrame(refresh)
      if (mac) syncAfterTransition()
    })
    void refresh()
  }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', attach, { once: true })
  else void attach()
})()
