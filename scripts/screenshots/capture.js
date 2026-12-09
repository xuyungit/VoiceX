// Run with playwright-cli run-code --filename=scripts/screenshots/capture.js
async (page) => {
  const browser = page.context().browser()
  const makeContext = async (reducedMotion) => {
    const ctx = await browser.newContext({
      viewport: { width: 900, height: 650 }, deviceScaleFactor: 2,
      locale: 'en-US', timezoneId: 'Asia/Singapore', reducedMotion,
    })
    // Only the local fixture may receive requests, including fonts and images.
    await ctx.route('**/*', route => {
      const url = new URL(route.request().url())
      return url.origin === 'http://127.0.0.1:1523' ? route.continue() : route.abort()
    })
    // The HUD sizes its windows from the screen they open on. Resizing the
    // viewport also resizes Playwright's emulated screen, so pin one that
    // stands in for a laptop display.
    await ctx.addInitScript(() => {
      Object.defineProperty(window.screen, 'width', { get: () => 1120 })
      Object.defineProperty(window.screen, 'height', { get: () => 700 })
    })
    return ctx
  }
  const context = await makeContext('reduce')
  const hudContext = await makeContext('no-preference')
  const capturePage = await context.newPage()
  const hudPage = await hudContext.newPage()
  await capturePage.clock.setFixedTime(new Date('2026-12-09T10:30:00+08:00'))
  const errors = []
  for (const p of [capturePage, hudPage]) {
    p.on('pageerror', error => errors.push(String(error)))
    p.on('console', message => { if (message.type() === 'error') errors.push(message.text()) })
  }
  try {
    // The app's default window size (src-tauri/tauri.conf.json), so README
    // shots show what a first launch shows.
    const WINDOW = { width: 900, height: 650 }
    const THEMES = [['light', ''], ['dark', '-dark']]
    // The capsule and its shadow (HUD_SHADOW_PAD in window.rs), not the
    // transparent window around it.
    const capsuleClip = async (targetPage) => {
      const box = await targetPage.locator('#hudCapsule').boundingBox()
      return { x: box.x - 20, y: box.y - 20, width: box.width + 40, height: box.height + 40 }
    }
    const driveSpeechLevel = async (targetPage) => {
      // Seed a quiet room floor first, then deliver realistic mid-speech frames
      // so both the 1B hollow halo and Scheme A bottom horizon glow naturally.
      for (let i = 0; i < 4; i += 1) {
        await targetPage.evaluate(() => window.__fixtureEmit('state:audio_level', {
          level: 0.0012, bands: [-60, -59, -58, -60, -64], intervalMs: 20,
        }))
        await targetPage.waitForTimeout(30)
      }
      for (let i = 0; i < 10; i += 1) {
        await targetPage.evaluate(() => window.__fixtureEmit('state:audio_level', {
          level: 0.045, bands: [-38, -32, -29, -31, -39], intervalMs: 20,
        }))
        await targetPage.waitForTimeout(30)
      }
    }
    // Open a main-window route in one theme and wait until it has settled.
    const openPage = async (path, lang, theme) => {
      await capturePage.setViewportSize(WINDOW)
      await capturePage.goto(`http://127.0.0.1:1523/${path}${path.includes('?') ? '&' : '?'}lang=${lang}&theme=${theme}`)
      await capturePage.locator(`html[lang="${lang === 'zh' ? 'zh-CN' : 'en-US'}"][data-theme="${theme}"]`).waitFor()
      await capturePage.evaluate(() => document.fonts.ready)
    }

    let count = 0
    for (const lang of ['zh', 'en']) {
      for (const [theme, suffix] of THEMES) {
        for (const [route, filename] of [
          ['overview', 'main-window'],
          ['history', 'history'],
          ['general-settings', 'general-settings'],
          ['asr-settings', 'asr-settings'],
          ['llm-settings', 'llm-settings'],
          ['input-settings', 'input-settings'],
          ['reading-settings', 'reading-settings'],
        ]) {
          await openPage(route, lang, theme)
          await capturePage.locator('.page-title').waitFor()
          // Wait for Vue's route transition and initial backend fixture reads.
          await capturePage.waitForTimeout(450)
          if (route === 'history') {
            await capturePage.locator('.list-text').first().hover({ position: { x: 20, y: 8 } })
            await capturePage.waitForTimeout(200)
          } else {
            await capturePage.mouse.move(0, 0)
          }
          if (errors.length) throw new Error(errors.join('\n'))
          await capturePage.screenshot({ path: `assets/screenshots/${lang}/${filename}${suffix}.png`, animations: 'disabled' })
          count += 1
        }

        // Overview Insights tab: 52-week dictation activity heatmap & per-app breakdown.
        await openPage('overview', lang, theme)
        await capturePage.locator('.page-title').waitFor()
        await capturePage.getByRole('tab').nth(1).click()
        await capturePage.waitForTimeout(450)
        await capturePage.mouse.move(0, 0)
        if (errors.length) throw new Error(errors.join('\n'))
        await capturePage.screenshot({ path: `assets/screenshots/${lang}/overview-insights${suffix}.png`, animations: 'disabled' })
        count += 1

        await openPage('reading-settings', lang, theme)
        const translation = capturePage.locator('.settings-section').filter({
          has: capturePage.getByRole('heading', { name: lang === 'zh' ? /^朗读译文/ : /^Read translation/ }),
        })
        await translation.waitFor()
        await translation.evaluate(section => {
          const scroller = document.querySelector('.content-body')
          scroller.scrollTop += section.getBoundingClientRect().top - 24
        })
        await capturePage.waitForTimeout(400)
        await capturePage.mouse.move(0, 0)
        if (errors.length) throw new Error(errors.join('\n'))
        await capturePage.screenshot({ path: `assets/screenshots/${lang}/translate-reading-settings${suffix}.png`, animations: 'disabled' })
        count += 1

        // First launch: the fixture reports permissions missing, so Overview
        // shows its setup card. Only the card is captured: it reads at README
        // width and does not depend on the rest of the Overview layout.
        await openPage('overview?perm=missing', lang, theme)
        await capturePage.locator('.permission-card').waitFor()
        await capturePage.waitForTimeout(400)
        await capturePage.mouse.move(0, 0)
        if (errors.length) throw new Error(errors.join('\n'))
        await capturePage.locator('.permission-card').screenshot({ path: `assets/screenshots/${lang}/permission-setup${suffix}.png`, animations: 'disabled' })
        count += 1
      }

      // The HUD, caption, and drag helper have one look in both themes.
      // Window sizes match src-tauri/src/hud/window.rs on the pinned screen:
      // a share of its width plus HUD_SHADOW_PAD on each side.
      await hudPage.setViewportSize({ width: Math.floor(1120 * 0.5) + 40, height: 102 })
      await hudPage.goto(`http://127.0.0.1:1523/src/hud/index.html?lang=${lang}`)
      await hudPage.locator('body:not(.hud-loading)').waitFor()
      await hudPage.locator('#textArea').filter({ hasText: 'VoiceX' }).waitFor()
      await hudPage.evaluate(() => document.fonts.ready)
      await hudPage.waitForTimeout(260)
      await driveSpeechLevel(hudPage)
      const streamClip = await capsuleClip(hudPage)
      if (errors.length) throw new Error(errors.join('\n'))
      await hudPage.screenshot({ path: `assets/screenshots/${lang}/hud-window.png`, clip: streamClip, animations: 'disabled', omitBackground: true })
      console.log(`hud-window (${lang}): ${Math.round(streamClip.width)}x${Math.round(streamClip.height)}`)
      count += 1

      // The drag helper floats beside System Settings in its own transparent
      // window. Match WIDTH / HEIGHT in src-tauri/src/permissions/guide.rs.
      await capturePage.setViewportSize({ width: 420, height: 160 })
      await capturePage.goto(`http://127.0.0.1:1523/src/permission-guide/index.html?lang=${lang}&kind=accessibility`)
      await capturePage.locator('#title').filter({ hasText: lang === 'zh' ? '辅助功能' : 'Accessibility' }).waitFor()
      await capturePage.locator('#appIcon').evaluate(img => img.decode())
      await capturePage.evaluate(() => document.fonts.ready)
      if (errors.length) throw new Error(errors.join('\n'))
      await capturePage.screenshot({ path: `assets/screenshots/${lang}/permission-guide.png`, animations: 'disabled', omitBackground: true })
      count += 1

      await hudPage.setViewportSize({ width: Math.floor(1120 * 0.8) + 40, height: 134 })
      await hudPage.goto(`http://127.0.0.1:1523/src/hud/index.html?lang=${lang}&hud=reading`)
      await hudPage.locator('body.caption-mode:not(.hud-loading)').waitFor()
      await hudPage.locator('#textArea').filter({ hasText: lang === 'zh' ? '选中一段文字' : 'Select text' }).waitFor()
      await hudPage.evaluate(() => document.fonts.ready)
      await hudPage.waitForTimeout(400)
      const capClip = await capsuleClip(hudPage)
      if (errors.length) throw new Error(errors.join('\n'))
      await hudPage.screenshot({ path: `assets/screenshots/${lang}/reading-caption.png`, clip: capClip, animations: 'disabled', omitBackground: true })
      console.log(`reading-caption (${lang}): ${Math.round(capClip.width)}x${Math.round(capClip.height)}`)
      count += 1
    }

    // Language-neutral compact HUD states: 1B hollow soft halo (recording) &
    // ice-blue dual-wing rotating halo (waiting for ASR).
    await hudPage.setViewportSize({ width: Math.floor(1120 * 0.5) + 40, height: 102 })
    await hudPage.goto('http://127.0.0.1:1523/src/hud/index.html?lang=zh&hud=recording')
    await hudPage.locator('body:not(.hud-loading)').waitFor()
    await hudPage.waitForTimeout(260)
    await driveSpeechLevel(hudPage)
    const recClip = await capsuleClip(hudPage)
    if (errors.length) throw new Error(errors.join('\n'))
    await hudPage.screenshot({ path: 'assets/screenshots/hud-recording.png', clip: recClip, animations: 'disabled', omitBackground: true })
    console.log(`hud-recording: ${Math.round(recClip.width)}x${Math.round(recClip.height)}`)
    count += 1

    await hudPage.goto('http://127.0.0.1:1523/src/hud/index.html?lang=zh&hud=waiting')
    await hudPage.locator('body.recognizing:not(.hud-loading)').waitFor()
    await hudPage.waitForTimeout(260)
    await hudPage.evaluate(() => {
      const icon = document.querySelector('.icon-wait')
      if (icon) icon.style.transform = 'rotate(32deg)'
    })
    const waitClip = await capsuleClip(hudPage)
    if (errors.length) throw new Error(errors.join('\n'))
    await hudPage.screenshot({ path: 'assets/screenshots/hud-waiting.png', clip: waitClip, animations: 'disabled', omitBackground: true })
    console.log(`hud-waiting: ${Math.round(waitClip.width)}x${Math.round(waitClip.height)}`)
    count += 1

    console.log(`Captured ${count} screenshots; no browser errors.`)
  } finally {
    await hudContext.close()
    await context.close()
  }
}
