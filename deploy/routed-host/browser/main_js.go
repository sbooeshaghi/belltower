package main

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"syscall/js"
)

func promise(work func() (any, error)) js.Value {
	executor := js.FuncOf(func(_ js.Value, args []js.Value) any {
		resolve, reject := args[0], args[1]
		go func() {
			result, err := work()
			if err != nil {
				reject.Invoke(js.Global().Get("Error").New(err.Error()))
			} else {
				resolve.Invoke(result)
			}
		}()
		return nil
	})
	p := js.Global().Get("Promise").New(executor)
	executor.Release()
	return p
}

func request(client *http.Client, args []js.Value) (any, error) {
	method, path := args[0].String(), args[1].String()
	u, err := url.ParseRequestURI(path)
	if err != nil || u.IsAbs() || u.Host != "" || !strings.HasPrefix(path, "/") || strings.HasPrefix(path, "//") {
		return nil, errors.New("invalid workspace path")
	}
	if method != "GET" && method != "POST" {
		return nil, errors.New("invalid workspace method")
	}
	var headers map[string]string
	if err := json.Unmarshal([]byte(args[2].String()), &headers); err != nil {
		return nil, err
	}
	size := args[3].Get("byteLength").Int()
	if size > 32<<20 {
		return nil, errors.New("workspace request exceeds 32 MiB")
	}
	body := make([]byte, size)
	js.CopyBytesToGo(body, args[3])
	ctx, cancel := context.WithCancel(context.Background())
	signal := args[4]
	abort := js.FuncOf(func(js.Value, []js.Value) any { cancel(); return nil })
	signal.Call("addEventListener", "abort", abort)
	if signal.Get("aborted").Bool() {
		cancel()
	}
	cleanup := func() { signal.Call("removeEventListener", "abort", abort); abort.Release(); cancel() }
	req, err := http.NewRequestWithContext(ctx, method, "https://workspace.invalid"+path, bytes.NewReader(body))
	if err != nil {
		cleanup()
		return nil, err
	}
	for k, v := range headers {
		switch http.CanonicalHeaderKey(k) {
		case "Content-Type", "X-Belltower-Workspace", "X-Belltower-Participant", "If-None-Match", "Last-Event-Id":
			req.Header.Set(k, v)
		}
	}
	if method == "POST" {
		req.Header.Set("Origin", js.Global().Get("location").Get("origin").String())
	}
	res, err := client.Do(req)
	if err != nil {
		cleanup()
		return nil, err
	}
	result := js.Global().Get("Object").New()
	result.Set("status", res.StatusCode)
	h := js.Global().Get("Object").New()
	for _, k := range []string{"Content-Type", "ETag", "X-Workspace-File-Size", "Location", "Content-Disposition"} {
		if v := res.Header.Get(k); v != "" {
			h.Set(k, v)
		}
	}
	result.Set("headers", h)
	var once sync.Once
	var read, closeBody js.Func
	finish := func() {
		once.Do(func() { res.Body.Close(); cleanup(); read.Release(); closeBody.Release() })
	}
	read = js.FuncOf(func(js.Value, []js.Value) any {
		return promise(func() (any, error) {
			buf := make([]byte, 32768)
			n, err := res.Body.Read(buf)
			if n > 0 {
				jsBuf := js.Global().Get("Uint8Array").New(n)
				js.CopyBytesToJS(jsBuf, buf[:n])
				return jsBuf, nil
			}
			finish()
			if err == io.EOF {
				err = nil
			}
			return nil, err
		})
	})
	closeBody = js.FuncOf(func(js.Value, []js.Value) any { finish(); return nil })
	result.Set("read", read)
	result.Set("close", closeBody)
	return result, nil
}

func main() {
	js.Global().Set("openWorkspaceTLS", js.FuncOf(func(_ js.Value, a []js.Value) any {
		der, err := base64.StdEncoding.DecodeString(a[2].String())
		if err != nil {
			return err.Error()
		}
		client, err := workspaceClient(a[0].String(), a[1].String(), der)
		if err != nil {
			return err.Error()
		}
		return js.FuncOf(func(_ js.Value, args []js.Value) any {
			return promise(func() (any, error) { return request(client, args) })
		})
	}))
	select {}
}
