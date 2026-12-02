package main

import (
	"context"
	"errors"
	"io/fs"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
)

func safeEntry(s *scope, parent *scopedPath, rel string) (fs.FileInfo, error) {
	p, err := s.open(filepath.Join(parent.absolute, filepath.FromSlash(rel)), false)
	if err != nil {
		return nil, err
	}
	defer p.Close()
	return p.root.Stat(p.relative)
}

func fileGlob(ctx context.Context, s *scope, params map[string]any) toolResult {
	if err := noHostFlags(params); err != nil {
		return failed(err)
	}
	p, err := s.open(str(params, "path", "."), false)
	if err != nil {
		return failed(err)
	}
	defer p.Close()
	info, err := p.root.Stat(p.relative)
	if err != nil {
		return failed(err)
	}
	if !info.IsDir() {
		return failed(errors.New("glob requires a directory"))
	}
	pattern := str(params, "pattern", "**/*")
	limit := integer(params, "limit", 200)
	if limit < 1 || limit > 1000 {
		limit = 1000
	}
	if p.relative == "." {
		if data, ok := runNativeWorkspaceTool(ctx, s.workspace, "glob", map[string]any{
			"pattern":   pattern,
			"max_files": limit,
		}); ok {
			if rawFiles, ok := data["files"].([]any); ok {
				files := make([]string, 0, len(rawFiles))
				for _, item := range rawFiles {
					if rel, ok := item.(string); ok {
						files = append(files, filepath.FromSlash(rel))
					}
				}
				return toolResult{Success: true, Data: map[string]any{
					"pattern": pattern, "root": p.absolute, "count": len(files),
					"files": files, "source": "aria-native",
				}}
			}
		}
	}
	files := []string{}
	err = walk(ctx, p, pattern, 100000, func(rel string, _ fs.DirEntry) error {
		info, err := safeEntry(s, p, rel)
		if err != nil || !info.Mode().IsRegular() {
			return nil
		}
		files = append(files, filepath.FromSlash(rel))
		if len(files) >= limit {
			return fs.SkipAll
		}
		return nil
	})
	if err != nil {
		return failed(err)
	}
	return toolResult{Success: true, Data: map[string]any{"pattern": pattern, "root": p.absolute, "count": len(files), "files": files}}
}

func searchCode(ctx context.Context, s *scope, params map[string]any) toolResult {
	if err := noHostFlags(params); err != nil {
		return failed(err)
	}
	pattern := str(params, "pattern", "")
	if pattern == "" || len(pattern) > 8192 {
		return failed(errors.New("a nonempty search pattern of at most 8192 bytes is required"))
	}
	re, err := regexp.Compile("(?i)" + pattern)
	if err != nil {
		return failed(err)
	}
	p, err := s.open(str(params, "path", "."), false)
	if err != nil {
		return failed(err)
	}
	defer p.Close()
	info, err := p.root.Stat(p.relative)
	if err != nil {
		return failed(err)
	}
	if !info.IsDir() {
		return failed(errors.New("search_code requires a directory"))
	}
	matches := []map[string]any{}
	checked := 0
	glob := str(params, "glob", "")
	sourceOnly := glob == ""
	if sourceOnly {
		glob = "**/*"
	}
	if p.relative == "." && sourceOnly {
		if data, ok := runNativeWorkspaceTool(ctx, s.workspace, "search_code", map[string]any{
			"query":   pattern,
			"pattern": pattern,
			"path":    ".",
		}); ok {
			if rawHits, ok := data["hits"].([]any); ok {
				for _, item := range rawHits {
					hitStr, ok := item.(string)
					if !ok {
						continue
					}
					firstColon := strings.IndexByte(hitStr, ':')
					if firstColon <= 0 {
						continue
					}
					rest := hitStr[firstColon+1:]
					secondColon := strings.IndexByte(rest, ':')
					if secondColon <= 0 {
						continue
					}
					lineNum, err := strconv.Atoi(rest[:secondColon])
					if err != nil {
						continue
					}
					text := strings.TrimSpace(rest[secondColon+1:])
					matches = append(matches, map[string]any{
						"file":    filepath.FromSlash(hitStr[:firstColon]),
						"line":    lineNum,
						"content": capText(text, 200),
					})
					if len(matches) >= 50 {
						break
					}
				}
				return toolResult{Success: true, Data: map[string]any{
					"pattern": pattern, "path": p.absolute, "count": len(matches),
					"matches": matches, "source": "aria-native",
				}}
			}
		}
	}
	err = walk(ctx, p, glob, 100000, func(rel string, entry fs.DirEntry) error {
		if entry.IsDir() {
			base := filepath.Base(rel)
			if graphSkipDirs[base] || strings.HasPrefix(base, ".") {
				return fs.SkipDir
			}
			return nil
		}
		if sourceOnly && graphLanguageOf(rel) == "" {
			return nil
		}
		if checked >= 200 {
			return fs.SkipAll
		}
		checked++
		file, err := s.open(filepath.Join(p.absolute, filepath.FromSlash(rel)), false)
		if err != nil {
			return nil
		}
		defer file.Close()
		body, err := readRegular(file, 5_000_000)
		if err != nil {
			return nil
		}
		text := strings.ToValidUTF8(string(body), "�")
		text = strings.ReplaceAll(strings.ReplaceAll(text, "\r\n", "\n"), "\r", "\n")
		for i, line := range strings.Split(text, "\n") {
			if ctx.Err() != nil {
				return ctx.Err()
			}
			if re.MatchString(line) {
				matches = append(matches, map[string]any{"file": filepath.FromSlash(rel), "line": i + 1, "content": capText(strings.TrimSpace(line), 200)})
				if len(matches) >= 50 {
					return fs.SkipAll
				}
			}
		}
		return nil
	})
	if err != nil {
		return failed(err)
	}
	return toolResult{Success: true, Data: map[string]any{"pattern": pattern, "path": p.absolute, "count": len(matches), "matches": matches}}
}
