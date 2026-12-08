package main

import (
	"bufio"
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"encoding/hex"
	"fmt"
	"io"
	"math/big"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"
)

func TestHostTLSProtectsHTTPAndChecksTheInvitedCertificate(t *testing.T) {
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	template := &x509.Certificate{SerialNumber: big.NewInt(1), DNSNames: []string{"workspace.invalid"},
		NotBefore: time.Now().Add(-time.Hour), NotAfter: time.Now().Add(time.Hour),
		KeyUsage: x509.KeyUsageDigitalSignature, ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth}}
	der, err := x509.CreateCertificate(rand.Reader, template, template, &key.PublicKey, key)
	if err != nil {
		t.Fatal(err)
	}
	config := &tls.Config{MinVersion: tls.VersionTLS13,
		Certificates: []tls.Certificate{{Certificate: [][]byte{der}, PrivateKey: key}}}
	recorded := make(chan []byte, 2)
	const marker = "only the workspace reads this proof"
	const firstFrame = "data: first delta\n\n"
	const lastFrame = "data: " + marker + "\n\n"
	readFirst := make(chan struct{})
	ctx, cancel := context.WithTimeout(context.Background(), 8*time.Second)
	defer cancel()
	handler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ws, err := websocket.Accept(w, r, nil)
		if err != nil {
			t.Error(err)
			return
		}
		defer ws.CloseNow()
		plain, encrypted := net.Pipe()
		defer plain.Close()
		wire := websocket.NetConn(r.Context(), ws, websocket.MessageBinary)
		var incoming, outgoing bytes.Buffer
		done := make(chan struct{})
		go func() { io.Copy(encrypted, io.TeeReader(wire, &incoming)); encrypted.Close(); close(done) }()
		go func() {
			defer plain.Close()
			host := tls.Server(plain, config)
			if err := host.Handshake(); err != nil {
				t.Error(err)
				return
			}
			req, err := http.ReadRequest(bufio.NewReader(host))
			if err != nil {
				t.Error(err)
				return
			}
			data, _ := io.ReadAll(req.Body)
			if string(data) != marker {
				t.Errorf("wrong proof body %q", data)
			}
			fmt.Fprintf(host, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\nSet-Cookie: mine=host; Secure; HttpOnly; Path=/\r\n\r\n%x\r\n%s\r\n", len(firstFrame), firstFrame)
			// A buffering transport cannot see the final frame until it delivers the first.
			select {
			case <-readFirst:
				fmt.Fprintf(host, "%x\r\n%s\r\n0\r\n\r\n", len(lastFrame), lastFrame)
			case <-ctx.Done():
			}
		}()
		io.Copy(wire, io.TeeReader(encrypted, &outgoing))
		ws.CloseNow()
		<-done
		recorded <- append(incoming.Bytes(), outgoing.Bytes()...)
	})
	relay := httptest.NewServer(handler)
	defer relay.Close()
	sum := sha256.Sum256(der)
	address := "ws" + strings.TrimPrefix(relay.URL, "http")
	if _, err := workspaceClient(address, strings.Repeat("0", 64), der); err == nil {
		t.Fatal("accepted a different host certificate")
	}
	client, err := workspaceClient(address, hex.EncodeToString(sum[:]), der)
	if err != nil {
		t.Fatal(err)
	}
	req, _ := http.NewRequestWithContext(ctx, "POST", "https://workspace.invalid/proof", strings.NewReader(marker))
	response, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	first := make([]byte, len(firstFrame))
	if _, err := io.ReadFull(response.Body, first); err != nil || string(first) != firstFrame {
		t.Fatalf("first frame was not streamed: %q, %v", first, err)
	}
	close(readFirst)
	b, err := io.ReadAll(response.Body)
	response.Body.Close()
	if err != nil || string(b) != lastFrame {
		t.Fatalf("wrong response: %q, %v", b, err)
	}
	u, _ := url.Parse("https://workspace.invalid")
	if len(client.Jar.Cookies(u)) != 1 {
		t.Fatal("missing private host cookie")
	}
	select {
	case data := <-recorded:
		if len(data) == 0 || bytes.Contains(data, []byte(marker)) || bytes.Contains(data, []byte("mine=host")) {
			t.Fatal("relay did not receive the expected encrypted stream")
		}
	case <-ctx.Done():
		t.Fatal(ctx.Err())
	}
}
