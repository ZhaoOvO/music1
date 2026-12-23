const TRACK_URL = /^https:\/\/(?:www\.)?jamendo\.com\/track\/([1-9]\d{0,11})(?:[/?#]|$)/i;
const FORMATS = { standard: "mp31", high: "mp32", lossless: "flac" };

function clientId() {
  return host.cookie().match(/(?:^|;)\s*client_id=([a-zA-Z0-9_-]+)\s*(?:;|$)/)?.[1];
}

function tracks(client_id, params) {
  const response = host.http({
    url: "https://api.jamendo.com/v3.0/tracks/?" + host.qs({ client_id, type: "single albumtrack", ...params }),
    anonymous: true, follow_redirects: false,
  });
  if (response.status !== 200) return [];
  const data = JSON.parse(response.body);
  if (Number(data.headers?.code)) {
    host.unavailable(data.headers.code);
    return [];
  }
  if (!Array.isArray(data.results)) throw new Error("Invalid Jamendo search response");
  return data.results;
}

// Public track pages advertise their own stream via Open Graph. Fetch it afresh at playback.
function publicTrack(id) {
  const page = host.http({ url: "https://www.jamendo.com/track/" + id, anonymous: true });
  if (page.status !== 200) return null;
  const meta = key => page.body.match(new RegExp(`<meta (?:itemprop|property)="${key}" content="([^"]*)"`))?.[1]
    .replace(/&quot;/g, '"').replace(/&#39;|&apos;/g, "'").replace(/&amp;/g, "&") || "";
  if (meta("og:url").match(TRACK_URL)?.[1] !== id) return null;
  const name = meta("name");
  const title = meta("og:title");
  const end = title.indexOf(" - " + name + " |");
  return {
    id, name, artist_name: end < 0 ? "" : title.slice(0, end),
    image: meta("og:image"), audio: meta("og:audio:secure_url"),
  };
}

function mapTrack(t) {
  const image = t.image || t.album_image;
  return {
    id: String(t.id), source: "jamendo", title: t.name, artist: t.artist_name || "", album: t.album_name || "",
    duration_sec: Math.max(0, Math.round(t.duration) || 0),
    cover_url: /^https:\/\/usercontent\.jamendo\.com[/?][^\s\\]+$/i.test(image) ? image : null,
    is_vip: false, extra: { downloadable: t.audiodownload_allowed === true ? "1" : "0" },
  };
}

globalThis.plugin = {
  meta: { id: "jamendo", name: "Jamendo", version: "1.0.0" },

  search(query, limit = 25) {
    const search = query.trim();
    if (!search || limit <= 0) return [];
    const id = search.match(TRACK_URL)?.[1];
    const client = clientId();
    if (!client) {
      if (!id) {
        host.verificationRequired = true;
        return [];
      }
      const track = publicTrack(id);
      return track?.name ? [mapTrack(track)] : [];
    }
    const max = id ? 1 : Math.min(limit, 200);
    return tracks(client, { ...(id ? { id } : { search }), limit: max, imagesize: 500 })
      .filter(t => t?.name && /^[1-9]\d{0,11}$/.test(t.id) && (!id || String(t.id) === id))
      .slice(0, max).map(mapTrack);
  },

  getStream(track, quality) {
    const id = track.id;
    if (!/^[1-9]\d{0,11}$/.test(id) || !FORMATS[quality]) return null;
    const client = clientId();
    const item = client ? tracks(client, { id, audioformat: FORMATS[quality] })[0] : publicTrack(id);
    if (!item || String(item.id) !== id) return null;
    if (host.isPreview(item)) return host.previewOnly();
    const url = item.audio;
    if (typeof url !== "string" || !/^https:\/\/(?:[\w-]+\.)*storage\.jamendo\.com[/?][^\s\\#]+$/i.test(url)) return null;
    const trackId = url.match(/[?&]trackid=([^&]+)/)?.[1];
    if (trackId && trackId !== id) return null;
    const format = url.match(/[?&]format=([^&]+)/)?.[1] || (client ? FORMATS[quality] : "mp31");
    const actual = Object.keys(FORMATS).find(tier => FORMATS[tier] === format);
    if (!actual) return null;
    return { url, quality: actual, ext: format === "flac" ? "flac" : "mp3", resolved_from: "jamendo", cacheable: item.audiodownload_allowed === true };
  },
};
