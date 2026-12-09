// Run with playwright-cli run-code --filename=scripts/screenshots/capture.js
async (page) => {
  const context = await page.context().browser().newContext({
    viewport: { width: 900, height: 650 }, deviceScaleFactor: 2,
    locale: 'en-US', timezoneId: 'Asia/Singapore', reducedMotion: 'reduce',
  })
  // Only the local fixture may receive requests, including fonts and images.
  await context.route('**/*', route => {
    const url = new URL(route.request().url())
    return url.origin === 'http://127.0.0.1:1523' ? route.continue() : route.abort()
  })
  // The HUD sizes its windows from the screen they open on. Resizing the
  // viewport also resizes Playwright's emulated screen, so pin one that
  // stands in for a laptop display.
  await context.addInitScript(() => {
    Object.defineProperty(window.screen, 'width', { get: () => 1120 })
    Object.defineProperty(window.screen, 'height', { get: () => 700 })
  })
  const capturePage = await context.newPage()
  await capturePage.clock.setFixedTime(new Date('2026-11-05T10:30:00+08:00'))
  const errors = []
  capturePage.on('pageerror', error => errors.push(String(error)))
  capturePage.on('console', message => { if (message.type() === 'error') errors.push(message.text()) })
  try {
    // The app's default window size (src-tauri/tauri.conf.json), so README
    // shots show what a first launch shows.
    const WINDOW = { width: 900, height: 650 }
    const THEMES = [['light', ''], ['dark', '-dark']]
    // The capsule and its shadow (HUD_SHADOW_PAD in window.rs), not the
    // transparent window around it.
    const capsuleClip = async () => {
      const box = await capturePage.locator('#hudCapsule').boundingBox()
      return { x: box.x - 20, y: box.y - 20, width: box.width + 40, height: box.height + 40 }
    }
    // Open a main-window route in one theme and wait until it has settled.
    const openPage = async (path, lang, theme) => {
      await capturePage.setViewportSize(WINDOW)
      await capturePage.goto(`http://127.0.0.1:1523/${path}${path.includes('?') ? '&' : '?'}lang=${lang}&theme=${theme}`)
      await capturePage.locator(`html[lang="${lang === 'zh' ? 'zh-CN' : 'en-US'}"][data-theme="${theme}"]`).waitFor()
      await capturePage.evaluate(() => document.fonts.ready)
    }
    for (const lang of ['zh', 'en']) {
      for (const [theme, suffix] of THEMES) {
        for (const [route, filename] of [
          ['overview', 'main-window'],
          ['history', 'history'],
          ['asr-settings', 'asr-settings'],
          ['input-settings', 'input-settings'],
          ['reading-settings', 'reading-settings'],
        ]) {
          await openPage(route, lang, theme)
          await capturePage.locator('.page-title').waitFor()
          // Wait for Vue's route transition and initial backend fixture reads.
          await capturePage.waitForTimeout(400)
          if (route === 'history') {
            await capturePage.locator('.list-text').first().hover({ position: { x: 20, y: 8 } })
            await capturePage.waitForTimeout(200)
          } else {
            await capturePage.mouse.move(0, 0)
          }
          if (errors.length) throw new Error(errors.join('\n'))
          await capturePage.screenshot({ path: `assets/screenshots/${lang}/${filename}${suffix}.png`, animations: 'disabled' })
        }

        await openPage('reading-settings', lang, theme)
        const translation = capturePage.locator('.settings-section').filter({
          has: capturePage.getByRole('heading', { name: lang === 'zh' ? /^翻译并朗读/ : /^Translate and read/ }),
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

        // First launch: the fixture reports permissions missing, so Overview
        // shows its setup card. Only the card is captured: it reads at README
        // width and does not depend on the rest of the Overview layout.
        await openPage('overview?perm=missing', lang, theme)
        await capturePage.locator('.permission-card').waitFor()
        await capturePage.waitForTimeout(400)
        await capturePage.mouse.move(0, 0)
        if (errors.length) throw new Error(errors.join('\n'))
        await capturePage.locator('.permission-card').screenshot({ path: `assets/screenshots/${lang}/permission-setup${suffix}.png`, animations: 'disabled' })
      }

      // The HUD, caption, and drag helper have one look in both themes.
      // Window sizes match src-tauri/src/hud/window.rs on the pinned screen:
      // a share of its width plus HUD_SHADOW_PAD on each side.
      await capturePage.setViewportSize({ width: Math.floor(1120 * 0.5) + 40, height: 102 })
      await capturePage.goto(`http://127.0.0.1:1523/src/hud/index.html?lang=${lang}`)
      await capturePage.locator('body:not(.hud-loading)').waitFor()
      await capturePage.locator('#textArea').filter({ hasText: 'VoiceX' }).waitFor()
      await capturePage.evaluate(() => document.fonts.ready)
      // A steady voice level, so the mini waveform shows bars.
      for (let i = 0; i < 8; i += 1) {
        await capturePage.evaluate(() => window.__fixtureEmit('state:audio_level', {
          level: 0.06, bands: [-35, -32, -29, -31, -38], intervalMs: 20,
        }))
        await capturePage.waitForTimeout(50)
      }
      if (errors.length) throw new Error(errors.join('\n'))
      await capturePage.screenshot({ path: `assets/screenshots/${lang}/hud-window.png`, clip: await capsuleClip(), animations: 'disabled', omitBackground: true })

      // The drag helper floats beside System Settings in its own transparent
      // window. Match WIDTH / HEIGHT in src-tauri/src/permissions/guide.rs.
      await capturePage.setViewportSize({ width: 420, height: 160 })
      await capturePage.goto(`http://127.0.0.1:1523/src/permission-guide/index.html?lang=${lang}&kind=accessibility`)
      await capturePage.locator('#title').filter({ hasText: lang === 'zh' ? '辅助功能' : 'Accessibility' }).waitFor()
      await capturePage.locator('#appIcon').evaluate(img => img.decode())
      await capturePage.evaluate(() => document.fonts.ready)
      if (errors.length) throw new Error(errors.join('\n'))
      await capturePage.screenshot({ path: `assets/screenshots/${lang}/permission-guide.png`, animations: 'disabled', omitBackground: true })

      await capturePage.setViewportSize({ width: Math.floor(1120 * 0.8) + 40, height: 134 })
      await capturePage.goto(`http://127.0.0.1:1523/src/hud/index.html?lang=${lang}&hud=reading`)
      await capturePage.locator('body.caption-mode:not(.hud-loading)').waitFor()
      await capturePage.locator('#textArea').filter({ hasText: lang === 'zh' ? '选中一段文字' : 'Select text' }).waitFor()
      await capturePage.evaluate(() => document.fonts.ready)
      await capturePage.waitForTimeout(400)
      if (errors.length) throw new Error(errors.join('\n'))
      await capturePage.screenshot({ path: `assets/screenshots/${lang}/reading-caption.png`, clip: await capsuleClip(), animations: 'disabled', omitBackground: true })
    }
    console.log('Captured 34 bilingual screenshots; no browser errors.')
  } finally {
    await context.close()
  }
}
