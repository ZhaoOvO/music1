const origin = "https://www.lanrentingshu.com";
const bookLink = /^https?:\/\/(?:www\.)?(?:lanrentingshu\.com|lrts\.me)\/book\/([1-9]\d{0,15})\/?(?:[?#].*)?$/i;

function catalog(path, cookie) {
  const response = host.http({
    url: origin + path, anonymous: true, follow_redirects: false, timeout_ms: 5000,
    headers: cookie ? { Cookie: cookie } : {},
  });
  if (response.status !== 200) return null;
  return JSON.parse(response.body);
}

function book(id, title, narrator, author, cover, duration) {
  return {
    id: String(id), source: "lrts", title, artist: narrator || author || "",
    album: author ? "有声书 · " + author : "有声书", duration_sec: Math.max(0, Math.round(duration) || 0),
    cover_url: /^https:\/\/bookpic\.lrts\.me\/[\w-]+\.(?:png|jpg|webp)$/.test(cover) ? cover : null,
    isrc: null, extra: { track_view_url: origin + "/book/" + id, downloadable: "0" },
  };
}

globalThis.plugin = {
  meta: { id: "lrts", name: "懒人听书", version: "1.0.0" },

  search(query, limit = 25) {
    query = query.trim();
    if (!query || limit <= 0) return [];
    const link = bookLink.exec(query);
    if (link) {
      const info = catalog("/api/seo/entity/book/" + link[1] + "?page=1")?.info;
      if (!info?.bookName || String(info.bookId) !== link[1]) return [];
      return [book(link[1], info.bookName, info.anchorName, info.authorName, info.coverLarge, info.duration)];
    }
    if (/^https?:\/\//i.test(query)) return [];
    const result = catalog("/api/search/searchBookAlbum?" + host.qs({
      keyword: query, sort: 1, searchId: Date.now() + "-" + Math.random().toString(36).slice(2),
    }), host.cookie());
    if (!result) return [];
    const items = (result.data || result).bookAlbums;
    if (!Array.isArray(items)) {
      if (result.status) {
        host.unavailable(result.status);
        return [];
      }
      throw new Error("Invalid Lanren catalog response");
    }
    const books = [];
    for (const item of items) {
      if (item?.entityType !== 1 || !item.name || !/^[1-9]\d{0,15}$/.test(item.id) || !Number.isSafeInteger(Number(item.id))) continue;
      books.push(book(item.id, item.name, item.announcer, item.author, item.cover, item.duration));
      if (books.length >= limit) break;
    }
    return books;
  },

  getStream() { return null; },
};
