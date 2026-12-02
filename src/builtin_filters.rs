//! Built-in curated ad/tracker/script filter rules and privacy/cosmetic JS payloads.

pub const BUILTIN_FILTER_VERSION: &str = "2026.11.27-v6";

/// Curated network & cosmetic Adblock Plus / uBlock filter rules embedded directly
/// in the binary so ad/tracker blocking is instant offline on first launch.
pub const BUILTIN_FILTER_LIST: &str = r#"! Title: RustBrowser Built-in Shields (EasyList + EasyPrivacy + Peter Lowe + YouTube + Streaming Pop/Push)
! Version: 2026.11.27-v6

! --- Essential YouTube Playback & Navigation Allowlist (protects against remote $replace/filter over-blocking) ---
@@||www.youtube.com/watch?$xmlhttprequest,fetch,document
@@||www.youtube.com/playlist?$xmlhttprequest,fetch,document
@@||www.youtube.com/youtubei/v1/player?$xmlhttprequest,fetch
@@||www.youtube.com/youtubei/v1/get_watch?$xmlhttprequest,fetch
@@||www.youtube.com/youtubei/v1/next?$xmlhttprequest,fetch
@@||www.youtube.com/youtubei/v1/browse?$xmlhttprequest,fetch
@@||www.youtube.com/youtubei/v1/guide?$xmlhttprequest,fetch
@@||www.youtube.com/s/desktop/$script,stylesheet
@@||www.youtube.com/s/player/$script,stylesheet
@@||jnn-pa.googleapis.com^

! --- Major Ad Networks & Exchanges ---
||doubleclick.net^
||googlesyndication.com^
||googleadservices.com^
||adservice.google.com^
||ads.youtube.com^
||youtube.com/pagead/
||www.youtube.com/pagead/
||m.youtube.com/pagead/
||youtube.com/api/stats/ads
||www.youtube.com/api/stats/ads
||youtube.com/ptracking
||www.youtube.com/ptracking
||youtube.com/pcs/activeview
||www.youtube.com/pcs/activeview
||youtube.com/youtubei/v1/ad_break
||www.youtube.com/youtubei/v1/ad_break
||youtube.com/youtubei/v1/player/ad_break
||www.youtube.com/youtubei/v1/player/ad_break
||m.youtube.com/youtubei/v1/player/ad_break
||youtube.com/get_midroll_info
||www.youtube.com/get_midroll_info
||youtube.com/api/stats/qoe?*adformat=
||googleads.g.doubleclick.net^
||static.doubleclick.net^
||ad.doubleclick.net^
||stats.g.doubleclick.net^
||www.google.com/pagead/
||www.gstatic.com/youtube/img/promos/
||pagead2.googlesyndication.com^
||tpc.googlesyndication.com^
||ade.googlesyndication.com^
||fundingchoicesmessages.google.com^
||amazon-adsystem.com^
||aax.amazon-adsystem.com^
||adnxs.com^
||ib.adnxs.com^
||criteo.com^
||static.criteo.net^
||bidswitch.net^
||casalemedia.com^
||pubmatic.com^
||rubiconproject.com^
||openx.net^
||taboola.com^
||cdn.taboola.com^
||outbrain.com^
||widgets.outbrain.com^
||revcontent.com^
||mgid.com^
||smartadserver.com^
||advertising.com^
||ads.yahoo.com^
||ads.linkedin.com^
||ads-twitter.com^
||analytics.twitter.com^
||static.ads-twitter.com^
||ads.tiktok.com^
||analytics.tiktok.com^
||ads.pinterest.com^
||ct.pinterest.com^
||ads.reddit.com^
||events.redditmedia.com^
||alb.reddit.com^
||moatads.com^
||adroll.com^
||mediavine.com^
||adthrive.com^
||cafemedia.com^
||ezoic.net^
||propellerads.com^
||popads.net^
||popcash.net^
||exoclick.com^
||trafficjunky.net^
||adsterra.com^
||buysellads.com^
||carbonads.net^
||srv.carbonads.net^
||sharethrough.com^
||triplelift.com^
||teads.tv^
||yieldmo.com^
||33across.com^
||indexexchange.com^
||sovrn.com^
||media.net^
||zemanta.com^
||spotxchange.com^
||quantserve.com^
||scorecardresearch.com^
||imrworldwide.com^
||krxd.net^
||bluekai.com^
||demdex.net^
||omtrdc.net^
||2o7.net^
||everesttech.net^
||rlcdn.com^
||tapad.com^
||liadm.com^
||crwdcntrl.net^
||agkn.com^
||exelator.com^
||eyeota.net^
||lotame.com^

! --- Streaming, Popunder, Push Scam & Direct-Link Ad Networks ---
||highperformanceformat.com^
||effectivegatecpm.com^
||profitablecpmrate.com^
||topcreativeformat.com^
||alwingulla.com^
||monetag.com^
||multitag.com^
||tsyndicate.com^
||pxl.tsyndicate.com^
||acscdn.com^
||realsrv.com^
||syndication.realsrv.com^
||magsrv.com^
||exosrv.com^
||clickadu.com^
||onclickalgo.com^
||onclickmax.com^
||wpadmngr.com^
||hilltopads.net^
||hilltopads.com^
||galaksion.com^
||juicyads.com^
||trafficstars.com^
||bidgear.com^
||viads.com^
||adskeeper.com^
||adskeeper.co.uk^
||admaven.com^
||dolohen.com^
||notix.io^
||richads.com^
||richpush.co^
||evadav.com^
||rollerads.com^
||mondiad.com^
||pushground.com^
||pushame.com^
||pushengage.com^
||gravitec.net^
||popmyads.com^
||bidvertiser.com^
||a-ads.com^
||histats.com^
||dtscout.com^
||rtmark.net^
||ouchless.com^
||onclasrv.com^
||onmarshtompor.com^
||glizauvo.net^
||whoursie.com^
||etzbn.com^
||bedrapiona.com^

! --- Analytics, Session Replay & Telemetry Trackers ---
||google-analytics.com^
||ssl.google-analytics.com^
||www.google-analytics.com^
||googletagmanager.com^
||googletagservices.com^
||clarity.ms^
||hotjar.com^
||static.hotjar.com^
||script.hotjar.com^
||fullstory.com^
||rs.fullstory.com^
||mouseflow.com^
||crazyegg.com^
||luckyorange.com^
||inspectlet.com^
||mixpanel.com^
||cdn.mxpnl.com^
||api-js.mixpanel.com^
||segment.com^
||cdn.segment.com^
||api.segment.io^
||amplitude.com^
||cdn.amplitude.com^
||api2.amplitude.com^
||heapanalytics.com^
||cdn.heapanalytics.com^
||newrelic.com^
||js-agent.newrelic.com^
||bam.nr-data.net^
||sentry-cdn.com^
||browser.sentry-cdn.com^
||bugsnag.com^
||logrocket.io^
||cdn.lr-ingest.io^
||kissmetrics.com^
||optimizely.com^
||cdn.optimizely.com^
||vwo.com^
||dev.visualwebsiteoptimizer.com^
||chartbeat.com^
||static.chartbeat.com^
||parsely.com^
||pixel.wp.com^
||stats.wp.com^
||mc.yandex.ru^
||metrika.yandex.ru^
||connect.facebook.net/en_US/fbevents.js$script
||connect.facebook.net^*/fbevents.js$script
||tr.snapchat.com^
||sc-static.net/scevent.min.js$script
||bat.bing.com^
||browser.events.data.microsoft.com^
||vortex.data.microsoft.com^
||telemetry.mozilla.org^
||braze.com^
||sdk.iad-01.braze.com^
||onesignal.com^
||cdn.onesignal.com^
||intercom.io^
||widget.intercom.io^
||drift.com^
||js.driftt.com^
||hubspot.com/hs-scripts^
||js.hs-analytics.net^
||js.hs-banner.com^
||js.hsadspixel.net^
||track.hubspot.com^
||marketo.net^
||munchkin.marketo.net^
||pardot.com^
||pi.pardot.com^
||branch.io^
||app.link^
||appsflyer.com^
||adjust.com^
||kochava.com^

! --- Generic Path / Query Ad & Beacon Patterns ---
/pagead/*
/adserver/*
/adsystem/*
/advert/*
/adbanner/*
/ads/banner*
/doubleclick/*
/prebid*.js$script
/gpt.js$script
/pubads_impl*.js$script
/show_ads.js$script
/adsbygoogle.js$script
/invoke.js$script,third-party
/popunder*.js$script
/pop.js$script,third-party
/socialbar*.js$script
/inpagepush*.js$script
/in-page-push*.js$script
/adprovider.js$script
/aclib.js$script
||*/vast.xml$third-party
/pixel.gif^
/beacon.js$script
||*/analytics.js$script,third-party
||*/gtag/js$script,third-party
||*/fbevents.js$script,third-party

! --- Cosmetic Filters (Hide leftover ad containers cleanly) ---
##.adsbygoogle
##ins.adsbygoogle
##.ad-box
##.adsbox
##.ad-wrapper
##.ad-slot
##.ad-unit
##.sponsored-content
##div[id^="div-gpt-ad"]
##div[id^="container-"][class*="ad"]
##div[class*="ad-banner"]
##div[class*="ad-container"]
##div[id*="google_ads_iframe"]
##iframe[id^="google_ads_"]
##iframe[src*="adsterra"]
##iframe[src*="exoclick"]
##iframe[src*="realsrv"]
##iframe[src*="magsrv"]
##iframe[src*="tsyndicate"]
##iframe[src*="highperformanceformat"]
##aside[class*="sponsored"]
##.taboola-widget
##.OUTBRAIN
##.trc_rbox_container
##[data-ad-slot]
##[data-ad-client]
##[aria-label="Advertisement"]

! --- YouTube Cosmetic Ad Selectors ---
youtube.com##ad-slot-renderer
youtube.com##ytd-ad-slot-renderer
youtube.com##ytd-in-feed-ad-layout-renderer
youtube.com##ytd-banner-promo-renderer
youtube.com##ytd-promoted-sparkles-web-renderer
youtube.com##ytd-promoted-sparkles-text-search-renderer
youtube.com##ytd-promoted-video-renderer
youtube.com##ytd-compact-promoted-video-renderer
youtube.com##ytd-search-pyv-renderer
youtube.com##ytd-display-ad-renderer
youtube.com##ytd-companion-slot-renderer
youtube.com##ytd-action-companion-ad-renderer
youtube.com##ytd-player-legacy-desktop-watch-ads-renderer
youtube.com##ytd-statement-banner-renderer
youtube.com##ytd-mealbar-promo-renderer
youtube.com##ytd-enforcement-message-view-model
youtube.com##ytd-brand-video-shelf-renderer
youtube.com##ytd-brand-video-singleton-renderer
youtube.com###masthead-ad
youtube.com###player-ads
youtube.com###merch-shelf
youtube.com##.ytp-ad-module
youtube.com##.ytp-ad-overlay-container
youtube.com##.ytp-ad-text-overlay
youtube.com##.ytp-ad-player-overlay
youtube.com##.ytp-ad-player-overlay-layout
youtube.com##ytd-engagement-panel-section-list-renderer[target-id="engagement-panel-ads"]
"#;

/// Public filter list endpoints used by the background filter updater.
pub const REMOTE_FILTER_LISTS: &[(&str, &str)] = &[
    ("EasyList", "https://easylist.to/easylist/easylist.txt"),
    ("EasyPrivacy", "https://easylist.to/easylist/easyprivacy.txt"),
    (
        "uBlock Filters — Ads",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/filters.txt",
    ),
    (
        "uBlock Filters — Badware",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/badware.txt",
    ),
    (
        "uBlock Filters — Annoyances",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/annoyances-others.txt",
    ),
    (
        "Peter Lowe's Ad & Tracker List",
        "https://pgl.yoyo.org/adservers/serverlist.php?hostformat=adblockplus&showintro=0&mimetype=plaintext",
    ),
];

/// Early document-start Shields scriptlet injected before page inline scripts execute.
/// Defuses adware/popunder globals, Web Push scam permission prompts, scripted popunders,
/// transparent click-hijack layers (while leaving CAPTCHAs untouched), and dynamic cosmetic probes.
pub const SHIELDS_DOCUMENT_START_JS: &str = r#"(function() {
  if (window.__rbShieldsInit) return;
  window.__rbShieldsInit = true;
  if (!/^https?:$/i.test(location.protocol)) return;

  const disabledHosts = new Set(__RB_DISABLED_HOSTS__);
  function isHostDisabled(rawHost) {
    if (!rawHost) return false;
    const h = String(rawHost).toLowerCase();
    if (disabledHosts.has(h)) return true;
    const bare = h.replace(/^www\./, '');
    return disabledHosts.has(bare) || disabledHosts.has('www.' + bare);
  }
  if (isHostDisabled(location.hostname)) return;
  try {
    if (window.top && window.top !== window && isHostDisabled(window.top.location.hostname)) return;
  } catch (_) {}
  try {
    if (document.referrer) {
      const refHost = new URL(document.referrer).hostname;
      if (isHostDisabled(refHost)) return;
    }
  } catch (_) {}

  // 1. Deny Web Push notification permission scams ("Click Allow if you are not a robot")
  try {
    if (typeof Notification !== 'undefined') {
      Object.defineProperty(Notification, 'permission', {
        get: () => 'denied',
        configurable: false
      });
      Notification.requestPermission = function(cb) {
        if (typeof cb === 'function') {
          try { cb('denied'); } catch (_) {}
        }
        return Promise.resolve('denied');
      };
    }
    if (typeof PushManager !== 'undefined' && PushManager.prototype) {
      PushManager.prototype.subscribe = function() {
        return Promise.reject(new DOMException('Blocked by RustBrowser Shields', 'NotAllowedError'));
      };
    }
  } catch (_) {}

  // 2. Defuse well-known streaming adware & popunder globals (uBlock-style trap properties)
  const trapGlobals = [
    'popns', '_pop', 'BetterJsPop', 'PopAds', 'popvars',
    'exoLoader', 'adsbyexoclick', 'Adskeeper', 'aclib', 'atOptions',
    'ts_popunder', 'clickadu', '__htapop', 'ipp_options', 'pJSCallback'
  ];
  for (const key of trapGlobals) {
    try {
      Object.defineProperty(window, key, {
        get: () => undefined,
        set: () => {},
        configurable: false
      });
    } catch (_) {}
  }

  // 3. Guard window.open + programmatic a.click() against unsolicited ad/popunder click hijacks
  //    while always preserving legitimate user-triggered downloads (blob:, data:, magnet:, <a download>, CDNs, forms).
  let currentTrustedAnchor = null;
  let lastUserGestureAt = 0;
  const adUrlRx = /(?:zoneid=|clickid=|popunder|tsyndicate|alwingulla|highperformanceformat|effectivegatecpm|profitablecpmrate|realsrv|magsrv|onclick)/i;
  const featRx = /(?:width=|height=|left=|top=|popunder|menubar\s*=\s*no|toolbar\s*=\s*no)/i;

  function hasRecentUserGesture() {
    try {
      if (navigator.userActivation && navigator.userActivation.isActive) return true;
    } catch (_) {}
    return lastUserGestureAt > 0 && (performance.now() - lastUserGestureAt) < 3500;
  }

  function isDownloadOrSpecialAnchor(a, href) {
    if (!a) return false;
    try {
      if (a.hasAttribute && a.hasAttribute('download')) return true;
    } catch (_) {}
    return /^(?:blob:|data:|magnet:|mailto:|tel:)/i.test(href || '');
  }

  function sendPopupGestureUrl(url, rightClick) {
    if (window.ipc && typeof window.ipc.postMessage === 'function') {
      try {
        window.ipc.postMessage(JSON.stringify({
          type: 'allow_popup_once',
          url: String(url || ''),
          right_click: !!rightClick
        }));
      } catch (_) {}
    }
  }

  function isInvisibleOverlayAnchor(a) {
    if (!a || a.tagName !== 'A') return false;
    try {
      if (a.hasAttribute && a.hasAttribute('download')) return false;
      const href = a.href || '';
      if (/^(?:blob:|data:|magnet:)/i.test(href)) return false;
      const cross = href && !href.startsWith(location.origin);
      const isBlank = (a.getAttribute('target') || '').toLowerCase() === '_blank';
      if (!cross && !isBlank) return false;
      const st = getComputedStyle(a);
      const r = a.getBoundingClientRect();
      const zi = parseInt(st.zIndex || '0', 10);
      if (parseFloat(st.opacity || '1') < 0.05 && (r.width >= window.innerWidth * 0.4 || r.height >= window.innerHeight * 0.35)) {
        return true;
      }
      const empty = !(a.innerText || '').trim() && !a.querySelector('img,svg,canvas,video,[class*="icon"],[class*="logo"]');
      if (
        empty &&
        cross &&
        (st.position === 'fixed' || st.position === 'absolute') &&
        (zi >= 999 || (r.width >= window.innerWidth * 0.6 && r.height >= window.innerHeight * 0.45))
      ) {
        return true;
      }
    } catch (_) {}
    return false;
  }

  try {
    const origAnchorClick = HTMLAnchorElement.prototype.click;
    HTMLAnchorElement.prototype.click = function() {
      const href = (this && this.href) ? String(this.href) : '';
      const isBlank = ((this && this.getAttribute && this.getAttribute('target')) || '').toLowerCase() === '_blank';
      const cross = href && !href.startsWith(location.origin);
      const specialOrDownload = isDownloadOrSpecialAnchor(this, href);
      const gestureOk = currentTrustedAnchor === this || hasRecentUserGesture();
      if (adUrlRx.test(href) && currentTrustedAnchor !== this) {
        return;
      }
      if (!specialOrDownload && (isBlank || cross) && !gestureOk) {
        return;
      }
      if (gestureOk || specialOrDownload) {
        sendPopupGestureUrl(href, false);
      }
      return origAnchorClick.apply(this, arguments);
    };
  } catch (_) {}

  try {
    const origOpen = window.open;
    window.open = function(url, target, features) {
      const u = url == null ? '' : String(url).trim();
      const f = features == null ? '' : String(features);
      if (adUrlRx.test(u)) {
        return null;
      }
      const gestureOk = hasRecentUserGesture();
      if ((!u || /^about:blank/i.test(u)) && (!gestureOk || featRx.test(f))) {
        return null;
      }
      if (featRx.test(f) && !gestureOk) {
        return null;
      }
      if (gestureOk) {
        sendPopupGestureUrl(u || 'about:blank', false);
      }
      return origOpen.apply(this, arguments);
    };
  } catch (_) {}

  document.addEventListener('pointerdown', (e) => {
    if (!e.isTrusted) return;
    lastUserGestureAt = performance.now();
    const a = e.target && e.target.closest ? e.target.closest('a[href]') : null;
    if (a) {
      if (isInvisibleOverlayAnchor(a)) {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        a.remove();
        return;
      }
      const r = a.getBoundingClientRect();
      if (r.width > 0 || r.height > 0 || a.children.length > 0) {
        currentTrustedAnchor = a;
        setTimeout(() => { if (currentTrustedAnchor === a) currentTrustedAnchor = null; }, 1200);
        sendPopupGestureUrl(a.href || '', e.button === 2);
      }
      return;
    }
    const interactive = e.target && e.target.closest
      ? e.target.closest('button, input[type="submit"], input[type="button"], [role="button"], [download], form')
      : null;
    if (interactive) {
      sendPopupGestureUrl('', e.button === 2);
    }
  }, true);

  document.addEventListener('mousedown', (e) => {
    if (!e.isTrusted) return;
    lastUserGestureAt = performance.now();
    if (e.button !== 2) return;
    const a = e.target && e.target.closest ? e.target.closest('a[href]') : null;
    if (a && !isInvisibleOverlayAnchor(a)) {
      sendPopupGestureUrl(a.href || '', true);
    }
  }, true);

  document.addEventListener('keydown', (e) => {
    if (!e.isTrusted) return;
    if (e.key === 'Enter' || e.key === ' ') {
      lastUserGestureAt = performance.now();
      const a = e.target && e.target.closest ? e.target.closest('a[href]') : null;
      if (a && !isInvisibleOverlayAnchor(a)) {
        currentTrustedAnchor = a;
        setTimeout(() => { if (currentTrustedAnchor === a) currentTrustedAnchor = null; }, 1200);
        sendPopupGestureUrl(a.href || '', false);
      } else {
        sendPopupGestureUrl('', false);
      }
    }
  }, true);

  document.addEventListener('submit', (e) => {
    if (hasRecentUserGesture()) {
      const action = (e.target && e.target.getAttribute && e.target.getAttribute('action')) || location.href;
      sendPopupGestureUrl(action, false);
    }
  }, true);

  const guardSyntheticClick = (e) => {
    if (e.isTrusted) {
      lastUserGestureAt = performance.now();
    }
    const a = e.target && e.target.closest ? e.target.closest('a[href]') : null;
    if (!a) return;
    const href = a.href || '';
    const isBlank = (a.getAttribute('target') || '').toLowerCase() === '_blank';
    const cross = href && !href.startsWith(location.origin);
    if (isInvisibleOverlayAnchor(a)) {
      e.preventDefault();
      e.stopPropagation();
      e.stopImmediatePropagation();
      a.remove();
      return;
    }
    if (!e.isTrusted) {
      const specialOrDownload = isDownloadOrSpecialAnchor(a, href);
      const gestureOk = hasRecentUserGesture();
      if (adUrlRx.test(href) || (!specialOrDownload && (isBlank || cross) && !gestureOk)) {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
      } else if (specialOrDownload || gestureOk) {
        sendPopupGestureUrl(href, false);
      }
    }
  };
  document.addEventListener('click', guardSyntheticClick, true);
  document.addEventListener('auxclick', guardSyntheticClick, true);

  // 4. Neutralize transparent full-screen click-hijack overlays (skip real CAPTCHAs)
  //    and batch-probe new classes/IDs for dynamic cosmetic filtering.
  function isProtectedCaptchaNode(el) {
    try {
      const meta = (
        (el.id || '') + ' ' +
        (typeof el.className === 'string' ? el.className : '') + ' ' +
        (el.getAttribute && (el.getAttribute('src') || el.getAttribute('title')) || '')
      ).toLowerCase();
      return /recaptcha|hcaptcha|turnstile|cloudflare|altcha/.test(meta);
    } catch (_) {
      return false;
    }
  }

  function scrubHijackNode(el) {
    if (!el || el.nodeType !== 1 || el === document.documentElement || el === document.body) return;
    if (el.children && el.children.length > 0) return;
    // Fast-path inline style check before ever touching getComputedStyle / layout reflow.
    const inlinePos = el.style ? el.style.position : '';
    const inlineZi = el.style ? parseInt(el.style.zIndex || '0', 10) : 0;
    const inlineOp = el.style && el.style.opacity !== '' ? parseFloat(el.style.opacity) : 1;
    if (inlinePos !== 'fixed' && inlineZi < 9999 && inlineOp > 0.05) return;
    if (isProtectedCaptchaNode(el)) return;
    try {
      const st = getComputedStyle(el);
      if (st.position === 'fixed') {
        const zi = parseInt(st.zIndex || '0', 10);
        const op = parseFloat(st.opacity || '1');
        if (op <= 0.05 && zi >= 9999) {
          const r = el.getBoundingClientRect();
          if (r.width >= window.innerWidth * 0.8 && r.height >= window.innerHeight * 0.8) {
            el.style.setProperty('pointer-events', 'none', 'important');
            el.style.setProperty('display', 'none', 'important');
          }
        }
      }
    } catch (_) {}
  }

  const isYtHostEarly = /(^|\.)youtube(?:-nocookie)?\.com$/i.test(location.hostname || '');
  const seenClasses = new Set();
  const seenIds = new Set();
  const pendingClasses = [];
  const pendingIds = [];
  const pendingNodes = [];
  let flushTimer = null;
  let walkTimer = null;

  function collectTokens(el) {
    if (isYtHostEarly || !el || el.nodeType !== 1 || isProtectedCaptchaNode(el)) return;
    if (el.id && !seenIds.has(el.id)) {
      seenIds.add(el.id);
      if (pendingIds.length < 250) pendingIds.push(el.id);
    }
    if (el.classList && el.classList.length > 0) {
      for (const cls of el.classList) {
        if (cls && !seenClasses.has(cls)) {
          seenClasses.add(cls);
          if (pendingClasses.length < 250) pendingClasses.push(cls);
        }
      }
    }
  }

  function flushProbe() {
    flushTimer = null;
    if (isYtHostEarly || (pendingClasses.length === 0 && pendingIds.length === 0)) return;
    const classes = pendingClasses.splice(0, 250);
    const ids = pendingIds.splice(0, 250);
    if (window.ipc && typeof window.ipc.postMessage === 'function') {
      try {
        window.ipc.postMessage(JSON.stringify({
          type: 'cosmetic_probe',
          url: location.href,
          classes: classes,
          ids: ids
        }));
      } catch (_) {}
    }
    if (pendingClasses.length > 0 || pendingIds.length > 0) {
      flushTimer = setTimeout(flushProbe, 350);
    }
  }

  function scheduleProbe() {
    if (!isYtHostEarly && !flushTimer) {
      flushTimer = setTimeout(flushProbe, 350);
    }
  }

  function walkElement(root) {
    if (!root || root.nodeType !== 1) return;
    scrubHijackNode(root);
    if (!isYtHostEarly) {
      collectTokens(root);
      if (root.querySelectorAll) {
        const descendants = root.querySelectorAll('[id],[class]');
        const limit = Math.min(descendants.length, 120);
        for (let i = 0; i < limit; i++) {
          scrubHijackNode(descendants[i]);
          collectTokens(descendants[i]);
        }
      }
    }
  }

  function drainPendingNodes() {
    walkTimer = null;
    const batch = pendingNodes.splice(0, 48);
    for (let i = 0; i < batch.length; i++) {
      walkElement(batch[i]);
    }
    if (pendingClasses.length > 0 || pendingIds.length > 0) {
      scheduleProbe();
    }
    if (pendingNodes.length > 0 && !walkTimer) {
      walkTimer = setTimeout(drainPendingNodes, 260);
    }
  }

  const startObserver = () => {
    const target = document.documentElement;
    if (!target) return;
    if (!isYtHostEarly) {
      pendingNodes.push(target);
      walkTimer = setTimeout(drainPendingNodes, 200);
    }
    const obs = new MutationObserver((mutations) => {
      if (isYtHostEarly) return;
      for (let i = 0; i < mutations.length; i++) {
        const added = mutations[i].addedNodes;
        for (let j = 0; j < added.length; j++) {
          const node = added[j];
          if (node.nodeType === 1 && pendingNodes.length < 64) {
            pendingNodes.push(node);
          }
        }
      }
      if (pendingNodes.length > 0 && !walkTimer) {
        walkTimer = setTimeout(drainPendingNodes, 260);
      }
    });
    if (!isYtHostEarly) {
      obs.observe(target, { childList: true, subtree: true });
    }
  };

  if (document.documentElement) {
    startObserver();
  } else {
    document.addEventListener('DOMContentLoaded', startObserver, { once: true });
  }

  // 5. YouTube Ad Shield: prune first-party player/feed JSON ad payloads,
  //    short-circuit ad_break/pagead fetches, hide ad containers, and fast-skip fallback SSAI ads.
  const ytHost = (location.hostname || '').toLowerCase();
  if (/(^|\.)youtube(?:-nocookie)?\.com$/.test(ytHost)) {
    const YT_AD_CSS = [
      'ad-slot-renderer',
      'ytd-ad-slot-renderer',
      'ytd-in-feed-ad-layout-renderer',
      'ytd-banner-promo-renderer',
      'ytd-promoted-sparkles-web-renderer',
      'ytd-promoted-sparkles-text-search-renderer',
      'ytd-promoted-video-renderer',
      'ytd-compact-promoted-video-renderer',
      'ytd-search-pyv-renderer',
      'ytd-display-ad-renderer',
      'ytd-companion-slot-renderer',
      'ytd-action-companion-ad-renderer',
      'ytd-player-legacy-desktop-watch-ads-renderer',
      'ytd-statement-banner-renderer',
      'ytd-mealbar-promo-renderer',
      'ytd-enforcement-message-view-model',
      'ytd-brand-video-shelf-renderer',
      'ytd-brand-video-singleton-renderer',
      'ytd-rich-item-renderer:has(ytd-ad-slot-renderer, ad-slot-renderer, ytd-in-feed-ad-layout-renderer, ytd-display-ad-renderer)',
      'ytd-rich-section-renderer:has(ytd-statement-banner-renderer, ytd-brand-video-shelf-renderer)',
      'ytd-reel-video-renderer:has(ytd-ad-slot-renderer, ad-slot-renderer)',
      'ytd-engagement-panel-section-list-renderer[target-id="engagement-panel-ads"]',
      'ytm-promoted-sparkles-web-renderer',
      'ytm-companion-ad-renderer',
      'tp-yt-paper-dialog:has(ytd-enforcement-message-view-model)',
      '#masthead-ad',
      '#player-ads',
      '#merch-shelf',
      '.ytp-ad-module',
      '.ytp-ad-overlay-container',
      '.ytp-ad-text-overlay',
      '.ytp-ad-player-overlay',
      '.ytp-ad-player-overlay-layout',
      '.ytp-ad-image-overlay',
      '.ytp-ad-action-interstitial'
    ].join(', ') + ' { display: none !important; }';

    const injectYtCss = () => {
      try {
        if (document.getElementById('__rb_yt_ad_css')) return;
        const root = document.head || document.documentElement;
        if (!root) return;
        const st = document.createElement('style');
        st.id = '__rb_yt_ad_css';
        st.textContent = YT_AD_CSS;
        root.appendChild(st);
      } catch (_) {}
    };
    injectYtCss();
    document.addEventListener('DOMContentLoaded', injectYtCss, { once: true });

    const YT_DROP_KEYS = [
      'adPlacements',
      'playerAds',
      'adSlots',
      'adBreakParams',
      'adBreakHeartbeatParams',
      'adNextParams',
      'adLayoutMetadata',
      'adSafetyReason',
      'adThrottled',
      'ssapConfig',
      'bkaEnforcementMessageViewModel',
      'enforcementMessageViewModel'
    ];
    const YT_AD_RENDERERS = [
      'adSlotRenderer',
      'reelAdSlotRenderer',
      'inFeedAdLayoutRenderer',
      'promotedSparklesWebRenderer',
      'promotedSparklesTextSearchRenderer',
      'displayAdRenderer',
      'bannerPromoRenderer',
      'actionCompanionAdRenderer',
      'compactPromotedVideoRenderer',
      'promotedVideoRenderer',
      'searchPyvRenderer',
      'carouselAdRenderer',
      'statementBannerRenderer',
      'mealbarPromoRenderer',
      'brandVideoSingletonRenderer',
      'brandVideoShelfRenderer',
      'playerLegacyDesktopWatchAdsRenderer',
      'enforcementMessageViewModel',
      'bkaEnforcementMessageViewModel'
    ];

    function isAdArrayItem(item) {
      if (!item || typeof item !== 'object') return false;
      for (let i = 0; i < YT_AD_RENDERERS.length; i++) {
        if (YT_AD_RENDERERS[i] in item) return true;
      }
      const rir = item.richItemRenderer;
      if (rir && rir.content && typeof rir.content === 'object') {
        if (
          'adSlotRenderer' in rir.content ||
          'displayAdRenderer' in rir.content ||
          'inFeedAdLayoutRenderer' in rir.content ||
          'promotedSparklesWebRenderer' in rir.content
        ) {
          return true;
        }
      }
      const ep = item.engagementPanelSectionListRenderer;
      if (ep && ep.panelIdentifier === 'engagement-panel-ads') return true;
      const reel = item.reelItemRenderer;
      if (reel && ('adSlotRenderer' in reel || 'reelAdSlotRenderer' in reel)) return true;
      return false;
    }

    function looksLikeYtPayload(obj) {
      if (!obj || typeof obj !== 'object') return false;
      if (Array.isArray(obj)) {
        return obj.length > 0 && obj.length <= 16 && obj.some((el) =>
          el && typeof el === 'object' && (
            'playerResponse' in el ||
            'watchNextResponse' in el ||
            'adPlacements' in el ||
            'adSlots' in el ||
            'response' in el
          )
        );
      }
      return (
        'adPlacements' in obj ||
        'playerAds' in obj ||
        'adSlots' in obj ||
        'adBreakParams' in obj ||
        'playerResponse' in obj ||
        'streamingData' in obj ||
        'contents' in obj ||
        'responseContext' in obj ||
        'onResponseReceivedEndpoints' in obj ||
        'onResponseReceivedActions' in obj ||
        'engagementPanels' in obj ||
        'auxiliaryUi' in obj
      );
    }

    const YT_SKIP_SUBTREES = new Set([
      'streamingData',
      'formats',
      'adaptiveFormats',
      'storyboards',
      'captions',
      'videoDetails',
      'microformat',
      'responseContext',
      'frameworkUpdates',
      'topbar',
      'header',
      'footer',
      'loggingDirectives',
      'trackingParams',
      'thumbnail',
      'thumbnails',
      'playerConfig',
      'playbackTracking',
      'heartbeatParams'
    ]);

    function pruneYtObject(node, depth) {
      if (!node || typeof node !== 'object' || depth > 12) return node;
      if (Array.isArray(node)) {
        for (let i = node.length - 1; i >= 0; i--) {
          const item = node[i];
          if (isAdArrayItem(item)) {
            try { node.splice(i, 1); } catch (_) {}
          } else if (item && typeof item === 'object') {
            pruneYtObject(item, depth + 1);
          }
        }
        return node;
      }
      if (node.nodeType) return node;
      for (let i = 0; i < YT_DROP_KEYS.length; i++) {
        const k = YT_DROP_KEYS[i];
        if (Object.prototype.hasOwnProperty.call(node, k)) {
          try { delete node[k]; } catch (_) {}
        }
      }
      const keys = Object.keys(node);
      for (let i = 0; i < keys.length; i++) {
        const k = keys[i];
        if (YT_SKIP_SUBTREES.has(k)) continue;
        const val = node[k];
        if (val && typeof val === 'object') {
          pruneYtObject(val, depth + 1);
        }
      }
      return node;
    }

    // Prune ytInitialPlayerResponse & ytInitialData the moment their inline <script>
    // executes during HTML streaming — without pre-defining premature undefined getters
    // on window (which raced with desktop_polymer.js on /watch).
    let lastPrunedPlayerRef = null;
    let lastPrunedDataRef = null;
    function pruneExistingYtGlobals() {
      try {
        const pr = window.ytInitialPlayerResponse;
        if (pr && typeof pr === 'object' && pr !== lastPrunedPlayerRef) {
          lastPrunedPlayerRef = pr;
          pruneYtObject(pr, 0);
        }
        const yd = window.ytInitialData;
        if (yd && typeof yd === 'object' && yd !== lastPrunedDataRef) {
          lastPrunedDataRef = yd;
          pruneYtObject(yd, 0);
        }
        const rawPr = window.ytplayer && window.ytplayer.config && window.ytplayer.config.args && window.ytplayer.config.args.raw_player_response;
        if (rawPr && typeof rawPr === 'object' && rawPr !== lastPrunedPlayerRef) {
          pruneYtObject(rawPr, 0);
        }
      } catch (_) {}
    }
    pruneExistingYtGlobals();
    if (document.readyState === 'loading') {
      const bootObs = new MutationObserver(() => {
        pruneExistingYtGlobals();
      });
      try {
        bootObs.observe(document, { childList: true, subtree: true });
      } catch (_) {}
      document.addEventListener('DOMContentLoaded', () => {
        bootObs.disconnect();
        pruneExistingYtGlobals();
      }, { once: true });
    } else {
      document.addEventListener('DOMContentLoaded', pruneExistingYtGlobals, { once: true });
    }
    window.addEventListener('yt-navigate-finish', pruneExistingYtGlobals);

    const ytAdJsonHintRx = /"(?:adPlacements|playerAds|adSlots|adBreakParams|adLayoutMetadata|ssapConfig|adSlotRenderer|reelAdSlotRenderer|inFeedAdLayoutRenderer|promotedSparkles|promotedVideoRenderer|searchPyvRenderer|displayAdRenderer|enforcementMessageViewModel|bkaEnforcementMessageViewModel)"/;
    try {
      const origParse = JSON.parse;
      JSON.parse = function(text) {
        const parsed = origParse.apply(this, arguments);
        try {
          if (typeof text === 'string' && ytAdJsonHintRx.test(text) && looksLikeYtPayload(parsed)) {
            pruneYtObject(parsed, 0);
          }
        } catch (_) {}
        return parsed;
      };
    } catch (_) {}

    try {
      const origRespJson = Response.prototype.json;
      Response.prototype.json = function() {
        return origRespJson.apply(this, arguments).then((data) => {
          try {
            if (looksLikeYtPayload(data)) {
              pruneYtObject(data, 0);
            }
          } catch (_) {}
          return data;
        });
      };
    } catch (_) {}

    const ytAdEndpointRx = /\/(?:youtubei\/v1\/(?:player\/)?ad_break|pagead\/|api\/stats\/ads|ptracking|pcs\/activeview|get_midroll_info)/i;
    try {
      const origFetch = window.fetch;
      window.fetch = function(input) {
        const url = typeof input === 'string'
          ? input
          : (input && typeof input.url === 'string' ? input.url : '');
        if (url && ytAdEndpointRx.test(url)) {
          return Promise.resolve(new Response('{}', {
            status: 200,
            headers: { 'Content-Type': 'application/json' }
          }));
        }
        return origFetch.apply(this, arguments);
      };
    } catch (_) {}

    // Fallback SSAI / pre-roll / mid-roll ad skipper & anti-adblock dialog dismissal
    let savedMuteBeforeAd = null;
    let savedRateBeforeAd = null;
    let adSkipTimer = null;
    function tickYtPlayer() {
      try {
        const player = document.getElementById('movie_player');
        const video = player ? player.querySelector('video.html5-main-video, video') : null;
        const adActive = !!(player && (
          player.classList.contains('ad-showing') ||
          player.classList.contains('ad-interrupting')
        ));
        if (adActive) {
          if (video) {
            if (savedMuteBeforeAd === null) savedMuteBeforeAd = !!video.muted;
            if (savedRateBeforeAd === null) savedRateBeforeAd = video.playbackRate || 1;
            video.muted = true;
            try { if (video.playbackRate < 16) video.playbackRate = 16; } catch (_) {}
            if (isFinite(video.duration) && video.duration > 0 && video.currentTime < video.duration - 0.1) {
              try { video.currentTime = video.duration; } catch (_) {}
            }
          }
          const skipBtns = document.querySelectorAll(
            '.ytp-skip-ad-button, .ytp-ad-skip-button, .ytp-ad-skip-button-modern, .ytp-ad-skip-button-container button, [id^="skip-button"] button, .ytp-ad-overlay-close-button'
          );
          for (let i = 0; i < skipBtns.length; i++) {
            try { skipBtns[i].click(); } catch (_) {}
          }
          if (!adSkipTimer) {
            adSkipTimer = setInterval(tickYtPlayer, 80);
          }
        } else {
          if (adSkipTimer) {
            clearInterval(adSkipTimer);
            adSkipTimer = null;
          }
          if (savedMuteBeforeAd !== null) {
            if (video) video.muted = savedMuteBeforeAd;
            savedMuteBeforeAd = null;
          }
          if (savedRateBeforeAd !== null) {
            if (video) {
              try { video.playbackRate = savedRateBeforeAd; } catch (_) {}
            }
            savedRateBeforeAd = null;
          }
        }

        const enforce = document.querySelector('ytd-enforcement-message-view-model');
        if (enforce) {
          const dlg = enforce.closest('tp-yt-paper-dialog') || enforce;
          dlg.remove();
          const backdrops = document.querySelectorAll('tp-yt-iron-overlay-backdrop');
          for (let i = 0; i < backdrops.length; i++) backdrops[i].remove();
          if (document.body) document.body.style.overflow = '';
          if (video && video.paused) {
            try { video.play(); } catch (_) {}
          }
        }
      } catch (_) {}
    }

    let ytPlayerObs = null;
    function attachYtPlayerObserver() {
      injectYtCss();
      tickYtPlayer();
      const player = document.getElementById('movie_player');
      if (player && !player.__rbObserved) {
        player.__rbObserved = true;
        if (ytPlayerObs) ytPlayerObs.disconnect();
        ytPlayerObs = new MutationObserver(tickYtPlayer);
        // Observe ONLY #movie_player's own class attribute (not subtree/childList) so
        // frame-by-frame timer/caption/control updates never stall the renderer.
        ytPlayerObs.observe(player, { attributes: true, attributeFilter: ['class'] });
      }
    }
    window.addEventListener('yt-navigate-finish', attachYtPlayerObserver);
    setInterval(attachYtPlayerObserver, 1200);
  }
})();"#;

/// Early-init fingerprinting protection script injected at document creation when enabled.
pub const FINGERPRINT_PROTECTION_JS: &str = r#"(function() {
  if (window.__nodeflowFpGuard) return;
  window.__nodeflowFpGuard = true;
  try {
    Object.defineProperty(navigator, 'globalPrivacyControl', { get: () => true, configurable: true });
    Object.defineProperty(navigator, 'doNotTrack', { get: () => '1', configurable: true });
    if (navigator.webdriver) {
      Object.defineProperty(navigator, 'webdriver', { get: () => false, configurable: true });
    }
    const origToDataURL = HTMLCanvasElement.prototype.toDataURL;
    HTMLCanvasElement.prototype.toDataURL = function() {
      try {
        const ctx = this.getContext('2d');
        if (ctx && this.width > 0 && this.height > 0 && this.width <= 512 && this.height <= 512) {
          const img = ctx.getImageData(0, 0, 1, 1);
          img.data[0] = img.data[0] ^ 1;
          ctx.putImageData(img, 0, 0);
        }
      } catch (_) {}
      return origToDataURL.apply(this, arguments);
    };
    const origGetParam = WebGLRenderingContext.prototype.getParameter;
    WebGLRenderingContext.prototype.getParameter = function(param) {
      if (param === 37445) return 'RustBrowser Privacy GPU';
      if (param === 37446) return 'RustBrowser Shielded Renderer';
      return origGetParam.apply(this, arguments);
    };
    if (typeof WebGL2RenderingContext !== 'undefined') {
      const origGetParam2 = WebGL2RenderingContext.prototype.getParameter;
      WebGL2RenderingContext.prototype.getParameter = function(param) {
        if (param === 37445) return 'RustBrowser Privacy GPU';
        if (param === 37446) return 'RustBrowser Shielded Renderer';
        return origGetParam2.apply(this, arguments);
      };
    }
  } catch (_) {}
})();"#;

/// Interactive Element Picker / Zapper script invoked on demand from the toolbar.
/// Sends `{ "type": "zapper_rule", "domain": "...", "selector": "..." }` via `window.ipc.postMessage`.
pub const ELEMENT_PICKER_JS: &str = r#"(function() {
  if (window.__nodeflowPickerActive) {
    if (window.__nodeflowPickerCleanup) window.__nodeflowPickerCleanup();
    return;
  }
  window.__nodeflowPickerActive = true;

  const overlay = document.createElement('div');
  overlay.id = '__nodeflow_picker_overlay';
  Object.assign(overlay.style, {
    position: 'fixed',
    pointerEvents: 'none',
    zIndex: '2147483646',
    border: '2px solid #EA4B71',
    background: 'rgba(234, 75, 113, 0.18)',
    boxShadow: '0 0 0 1px rgba(255, 109, 90, 0.7), 0 0 18px rgba(234, 75, 113, 0.45)',
    borderRadius: '4px',
    transition: 'all 40ms ease',
    display: 'none'
  });

  const banner = document.createElement('div');
  banner.id = '__nodeflow_picker_banner';
  Object.assign(banner.style, {
    position: 'fixed',
    top: '12px',
    right: '12px',
    zIndex: '2147483647',
    background: '#161124',
    color: '#F5F4F8',
    border: '1px solid #EA4B71',
    borderRadius: '10px',
    padding: '8px 14px',
    fontFamily: 'Segoe UI, sans-serif',
    fontSize: '12px',
    boxShadow: '0 8px 28px rgba(0, 0, 0, 0.55)',
    pointerEvents: 'none'
  });
  banner.innerHTML = '<strong style="color:#FF6D5A;">RustBrowser Element Zapper</strong> — Click any ad/box to block &nbsp;|&nbsp; <span style="color:#9B95B0;">Esc to cancel</span>';

  document.documentElement.appendChild(overlay);
  document.documentElement.appendChild(banner);

  let currentEl = null;

  function buildSelector(el) {
    if (!el || el === document.body || el === document.documentElement) return null;
    if (el.id && /^[A-Za-z_][A-Za-z0-9_-]*$/.test(el.id)) {
      return '#' + CSS.escape(el.id);
    }
    const parts = [];
    let node = el;
    for (let depth = 0; depth < 3 && node && node.nodeType === 1 && node !== document.body; depth++) {
      let seg = node.tagName.toLowerCase();
      if (node.classList && node.classList.length > 0) {
        const cls = Array.from(node.classList)
          .filter(c => c.length > 0 && c.length < 40 && !c.startsWith('__nodeflow'))
          .slice(0, 2);
        if (cls.length > 0) {
          seg += '.' + cls.map(c => CSS.escape(c)).join('.');
        }
      }
      parts.unshift(seg);
      node = node.parentElement;
    }
    return parts.join(' > ');
  }

  function cleanup() {
    window.__nodeflowPickerActive = false;
    window.__nodeflowPickerCleanup = null;
    document.removeEventListener('mousemove', onMove, true);
    document.removeEventListener('click', onClick, true);
    document.removeEventListener('keydown', onKey, true);
    overlay.remove();
    banner.remove();
  }
  window.__nodeflowPickerCleanup = cleanup;

  function onMove(e) {
    const el = document.elementFromPoint(e.clientX, e.clientY);
    if (!el || el === overlay || el === banner || el === document.documentElement || el === document.body) {
      overlay.style.display = 'none';
      currentEl = null;
      return;
    }
    currentEl = el;
    const rect = el.getBoundingClientRect();
    overlay.style.display = 'block';
    overlay.style.left = rect.left + 'px';
    overlay.style.top = rect.top + 'px';
    overlay.style.width = rect.width + 'px';
    overlay.style.height = rect.height + 'px';
  }

  function onClick(e) {
    e.preventDefault();
    e.stopPropagation();
    const target = currentEl || e.target;
    const selector = buildSelector(target);
    if (selector) {
      target.style.setProperty('display', 'none', 'important');
      if (window.ipc && typeof window.ipc.postMessage === 'function') {
        window.ipc.postMessage(JSON.stringify({
          type: 'zapper_rule',
          domain: location.hostname,
          selector: selector
        }));
      }
    }
    cleanup();
  }

  function onKey(e) {
    if (e.key === 'Escape') {
      e.preventDefault();
      cleanup();
    }
  }

  document.addEventListener('mousemove', onMove, true);
  document.addEventListener('click', onClick, true);
  document.addEventListener('keydown', onKey, true);
})();"#;

/// Document-start Chrome Web Store & Microsoft Edge Add-ons bridge script:
/// - Spoofs Chromium `navigator.userAgentData` on Edge Add-ons so "Get" unlocks cleanly
/// - Intercepts "Add to Chrome" / "Get" clicks and adds a native "+ Install in RustBrowser" button
/// - Communicates with Rust `ExtensionManager` via `window.ipc.postMessage`
pub const WEBSTORE_BRIDGE_JS: &str = r#"(function() {
  if (window.__rbWebStoreBridge) return;
  window.__rbWebStoreBridge = true;

  const host = (location.hostname || '').toLowerCase();
  const isCws = host === 'chromewebstore.google.com' || host === 'chrome.google.com';
  const isEdge = host === 'microsoftedge.microsoft.com';
  if (!isCws && !isEdge) return;

  // 1. Spoof navigator.userAgentData brands on Microsoft Edge Add-ons
  if (isEdge) {
    try {
      const origUad = navigator.userAgentData;
      const mapBrands = (list) => {
        const mapped = Array.isArray(list)
          ? list.map((b) =>
              b && typeof b.brand === 'string' && b.brand.includes('WebView')
                ? { brand: 'Microsoft Edge', version: b.version || '131' }
                : b
            )
          : [];
        if (!mapped.some((b) => b && b.brand === 'Microsoft Edge')) {
          mapped.unshift({ brand: 'Microsoft Edge', version: '131' });
        }
        return mapped;
      };
      if (origUad) {
        const fakeUad = {
          get brands() { return mapBrands(origUad.brands); },
          get mobile() { return !!origUad.mobile; },
          get platform() { return origUad.platform || 'Windows'; },
          getHighEntropyValues: async (hints) => {
            const vals = origUad.getHighEntropyValues
              ? await origUad.getHighEntropyValues(hints)
              : {};
            const out = Object.assign({}, vals);
            if (vals.brands) out.brands = mapBrands(vals.brands);
            if (vals.fullVersionList) out.fullVersionList = mapBrands(vals.fullVersionList);
            return out;
          },
          toJSON: () => ({
            brands: mapBrands(origUad.brands),
            mobile: !!origUad.mobile,
            platform: origUad.platform || 'Windows'
          })
        };
        Object.defineProperty(navigator, 'userAgentData', {
          get: () => fakeUad,
          configurable: true
        });
      }
    } catch (_) {}
  }

  function currentExtId() {
    const m = location.pathname.match(/\/detail\/(?:[^/]+\/)?([a-p]{32})(?:\/|$)/i);
    return m ? m[1].toLowerCase() : null;
  }

  let lastNativeBtn = null;
  let installing = false;

  function setButtonFeedback(ok, label) {
    installing = false;
    const pill = document.getElementById('__rb_store_install_btn');
    if (pill) {
      pill.textContent = (ok ? '✓ ' : '⚠ ') + label;
      pill.style.background = ok ? '#1F8B57' : '#D94343';
      pill.style.borderColor = ok ? '#29CC7A' : '#FF6D5A';
      pill.disabled = false;
    }
    if (lastNativeBtn) {
      try {
        lastNativeBtn.textContent = ok ? 'Installed in RustBrowser' : 'Retry Install';
        lastNativeBtn.disabled = false;
      } catch (_) {}
    }
  }

  window.__rbStoreInstallFeedback = function(ok, label) {
    setButtonFeedback(!!ok, String(label || (ok ? 'Installed!' : 'Failed')));
  };

  function triggerRustInstall(extId, nativeBtn) {
    if (!extId || installing) return;
    installing = true;
    lastNativeBtn = nativeBtn || null;
    const pill = document.getElementById('__rb_store_install_btn');
    if (pill) {
      pill.textContent = 'Installing into RustBrowser...';
      pill.style.background = '#7C3AED';
      pill.style.borderColor = '#A855F7';
    }
    if (nativeBtn) {
      try { nativeBtn.textContent = 'Installing...'; } catch (_) {}
    }
    if (window.ipc && typeof window.ipc.postMessage === 'function') {
      window.ipc.postMessage(JSON.stringify({
        type: 'install_store_ext',
        store: isEdge ? 'edge' : 'chrome',
        ext_id: extId
      }));
    }
  }

  function syncStoreDom() {
    const extId = currentExtId();
    let pill = document.getElementById('__rb_store_install_btn');
    if (!extId) {
      if (pill) pill.style.display = 'none';
      return;
    }

    if (!pill && document.body) {
      pill = document.createElement('button');
      pill.id = '__rb_store_install_btn';
      pill.textContent = '+ Install in RustBrowser';
      Object.assign(pill.style, {
        position: 'fixed',
        right: '20px',
        bottom: '20px',
        zIndex: '2147483646',
        background: '#EA4B71',
        color: '#ffffff',
        border: '1px solid #FF6D5A',
        borderRadius: '10px',
        padding: '10px 16px',
        fontFamily: 'Segoe UI, sans-serif',
        fontWeight: '600',
        fontSize: '13px',
        cursor: 'pointer',
        boxShadow: '0 8px 24px rgba(0, 0, 0, 0.35)'
      });
      pill.addEventListener('click', (e) => {
        e.preventDefault();
        e.stopPropagation();
        triggerRustInstall(currentExtId(), null);
      });
      document.body.appendChild(pill);
    } else if (pill) {
      pill.style.display = 'block';
    }

    if (isEdge && document.body) {
      const nodes = document.querySelectorAll('span, div, p');
      for (const el of nodes) {
        if (el.children && el.children.length > 0) continue;
        const t = (el.textContent || '').trim();
        if (t && t.length < 80 && t.toLowerCase().includes('incompatible with your browser')) {
          el.style.display = 'none';
        }
      }
      const buttons = document.querySelectorAll('button');
      for (const btn of buttons) {
        if (btn.id === '__rb_store_install_btn') continue;
        const txt = (btn.innerText || btn.textContent || '').trim().toLowerCase();
        if (txt === 'get' || txt === 'dapatkan') {
          if (btn.disabled || btn.getAttribute('aria-disabled') === 'true') {
            btn.disabled = false;
            btn.removeAttribute('disabled');
            btn.removeAttribute('aria-disabled');
            btn.style.cursor = 'pointer';
            btn.style.opacity = '1';
            btn.style.background = '#0078D4';
            btn.style.color = '#ffffff';
            btn.style.border = 'none';
          }
        }
      }
    }
  }

  document.addEventListener('click', (e) => {
    const extId = currentExtId();
    if (!extId) return;
    const btn = e.target && e.target.closest ? e.target.closest('button, [role="button"]') : null;
    if (!btn || btn.id === '__rb_store_install_btn') return;
    const txt = (btn.innerText || btn.textContent || '').trim().toLowerCase();
    if (
      txt === 'add to chrome' ||
      txt === 'get' ||
      txt === 'install' ||
      txt === 'tambahkan ke chrome' ||
      txt === 'dapatkan'
    ) {
      e.preventDefault();
      e.stopPropagation();
      e.stopImmediatePropagation();
      triggerRustInstall(extId, btn);
    }
  }, true);

  function boot() {
    syncStoreDom();
    if (document.body) {
      const obs = new MutationObserver(() => syncStoreDom());
      obs.observe(document.body, { childList: true, subtree: true });
    }
    setInterval(syncStoreDom, 700);
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', boot, { once: true });
  } else {
    boot();
  }
})();"#;
