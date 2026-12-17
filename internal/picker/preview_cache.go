package picker

import (
	"strings"
	"sync"
)

// previewCacheLimit caps the cache. A long picker session visits many panes,
// so the oldest entry goes out once the cap hits.
const previewCacheLimit = 8

type previewCacheEntry struct {
	key     uint64
	content string
}

// previewCache holds the last capture of every target it saw. A busy pane keeps
// printing while its agent status stays "working", so Status and ToolName
// cannot key the cache. The captured bytes key it instead: same bytes keep the
// cached render, new bytes replace it.
//
// Keeping one entry per target is what makes a switch back cheap: the pane the
// user left keeps its last capture, so the picker shows that capture instead of
// the "Loading preview..." placeholder while the new capture runs.
var previewCache = struct {
	sync.Mutex
	order   []string
	entries map[string]previewCacheEntry
}{entries: map[string]previewCacheEntry{}}

// previewContentKey hashes a capture with FNV-1a. Identical pane text gives the
// same key, so the render stays valid only while the text is unchanged.
func previewContentKey(content string) uint64 {
	const (
		offset64 = 14695981039346656037
		prime64  = 1099511628211
	)
	key := uint64(offset64)
	for i := 0; i < len(content); i++ {
		key ^= uint64(content[i])
		key *= prime64
	}
	return key
}

// cachedPreview returns the stored capture of target.
func cachedPreview(target string) (content string, key uint64, ok bool) {
	if target == "" {
		return "", 0, false
	}
	previewCache.Lock()
	defer previewCache.Unlock()
	entry, ok := previewCache.entries[target]
	if !ok {
		return "", 0, false
	}
	return entry.content, entry.key, true
}

// previewHasContent reports a stored capture with text in it. The preview pane
// shows the placeholder only when this is false.
func previewHasContent(target string) bool {
	content, _, ok := cachedPreview(target)
	return ok && strings.TrimSpace(content) != ""
}

// storePreviewCapture replaces the entry of target and returns the content key.
func storePreviewCapture(target, content string) uint64 {
	key := previewContentKey(content)
	if target == "" {
		return key
	}
	previewCache.Lock()
	if entry, ok := previewCache.entries[target]; ok && entry.key == key {
		// Same bytes: the cached render still serves, nothing to store.
		previewCache.Unlock()
		return key
	}
	if _, ok := previewCache.entries[target]; !ok {
		previewCache.order = append(previewCache.order, target)
	}
	previewCache.entries[target] = previewCacheEntry{key: key, content: content}
	for len(previewCache.order) > previewCacheLimit {
		drop := previewCache.order[0]
		previewCache.order = previewCache.order[1:]
		delete(previewCache.entries, drop)
	}
	previewCache.Unlock()
	return key
}

func invalidatePreviewCache(target string) {
	if target == "" {
		return
	}
	previewCache.Lock()
	if _, ok := previewCache.entries[target]; ok {
		delete(previewCache.entries, target)
		for i, t := range previewCache.order {
			if t == target {
				previewCache.order = append(previewCache.order[:i], previewCache.order[i+1:]...)
				break
			}
		}
	}
	previewCache.Unlock()
}
