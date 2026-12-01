// SPDX-License-Identifier: GPL-3.0-only
// The channel grid sometimes mounts its filter bar without stamping its videos.
// Use that component's own selected-tab data until its original cards appear.
(() => {
    const channelPath = () => {
        const parts = location.pathname.split('/').filter(Boolean);
        if (parts.at(-1) === 'videos') parts.pop();
        return (parts.length === 1 && /^@?[\p{L}\p{N}_.-]+$/u.test(parts[0]))
            || (parts.length === 2 && /^(channel|user|c)$/.test(parts[0]));
    };
    const thumbHost = /^https:\/\/(?:i|i[1-9])\.ytimg\.com\/vi(?:_webp)?\//;
    const text = value => typeof value === 'string' ? value :
        (value?.content || value?.simpleText || value?.runs?.map(run => run.text).join('') || '');
    const thumb = sources => {
        if (!Array.isArray(sources)) return '';
        const valid = sources.filter(source => typeof source?.url === 'string' && thumbHost.test(source.url));
        return (valid.find(source => source.width >= 300)?.url || valid.at(-1)?.url || '');
    };
    function getVideo(entry) {
        const content = entry?.richItemRenderer?.content;
        const model = content?.lockupViewModel;
        const legacy = content?.videoRenderer;
        const command = model?.rendererContext?.commandContext?.onTap?.innertubeCommand;
        const id = command?.watchEndpoint?.videoId || legacy?.navigationEndpoint?.watchEndpoint?.videoId;
        if (typeof id !== 'string' || !/^[A-Za-z0-9_-]{11}$/.test(id)) return null;
        const metadata = model?.metadata?.lockupMetadataViewModel;
        const title = text(metadata?.title || legacy?.title);
        const picture = thumb(model?.contentImage?.thumbnailViewModel?.image?.sources || legacy?.thumbnail?.thumbnails);
        if (!title || !picture) return null;
        return { id, title, picture };
    }

    const className = 'kaleidoscope-channel-videos';
    const sheet = document.createElement('style');
    sheet.textContent = `
        .${className} {
            display: grid; grid-template-columns: repeat(3, minmax(0, 1fr));
            gap: 20px 16px; padding: 12px 24px 24px;
        }
        .${className} a {
            display: block; min-width: 0; color: inherit; text-decoration: none;
            line-height: 1.35; font-size: 16px; font-weight: 600;
        }
        .${className} img {
            display: block; width: 100%; margin-bottom: 8px; border-radius: 10px;
        }
        @media (max-width: 900px) { .${className} { grid-template-columns: repeat(2, minmax(0, 1fr)) } }
        @media (max-width: 510px) { .${className} { grid-template-columns: minmax(0, 1fr) } }
    `;
    let gallery, lastData, items = [], next = 0;
    const addBatch = () => {
        for (const video of items.slice(next, next + 9)) {
            const link = document.createElement('a');
            link.href = '/watch?v=' + video.id;
            const image = document.createElement('img');
            image.src = video.picture;
            image.alt = '';
            link.append(image, document.createTextNode(video.title));
            gallery.appendChild(link);
        }
        next += 9;
    };
    const nearBottom = () => {
        if (gallery && next < items.length && gallery.getBoundingClientRect().bottom < innerHeight + 240) addBatch();
    };
    function refresh() {
        const activeTab = globalThis.ytInitialData?.contents?.twoColumnBrowseResultsRenderer?.tabs
            ?.find(tab => tab.tabRenderer?.selected)?.tabRenderer;
        const grid = channelPath() && document.querySelector('ytd-tabbed-page-header') &&
            Array.from(document.querySelectorAll('ytd-rich-grid-renderer')).find(node => node.getBoundingClientRect().width > 0);
        const contents = grid?.data?.contents;
        const native = grid?.querySelector('ytd-rich-item-renderer, yt-lockup-view-model');
        if (gallery && (!grid || native || gallery.parentElement !== grid || contents !== lastData)) {
            gallery.remove();
            gallery = null;
        }
        if (gallery || !grid || native || !Array.isArray(contents)) return;
        // Refuse unrelated rich grids. The channel header above and a Videos
        // route or the document's selected Videos tab identify this component.
        if (!location.pathname.replace(/\/$/, '').endsWith('/videos') && activeTab?.title !== 'Videos') return;
        const seen = new Set();
        items = contents.slice(0, 64).map(getVideo).filter(video => {
            if (!video || seen.has(video.id)) return false;
            seen.add(video.id);
            return true;
        });
        if (!items.length) return;
        lastData = contents;
        next = 0;
        if (!sheet.isConnected) document.head.appendChild(sheet);
        gallery = document.createElement('section');
        gallery.className = className;
        gallery.setAttribute('aria-label', 'Channel videos');
        grid.appendChild(gallery);
        addBatch();
    }
    // Debounce hydration so native cards get the first chance. Keep a low-cost
    // observer for native card arrival and for YouTube's in-page tab navigation.
    let refreshTimer;
    function schedule() {
        if (refreshTimer) return;
        refreshTimer = setTimeout(() => {
            refreshTimer = undefined;
            refresh();
        }, 900);
    }
    new MutationObserver(schedule).observe(document.documentElement, { childList: true, subtree: true });
    addEventListener('yt-navigate-finish', schedule);
    addEventListener('scroll', nearBottom);
    schedule();
})();
