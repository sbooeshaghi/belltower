package main

import (
	"context"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"encoding/hex"
	"errors"
	"net"
	"net/http"
	"net/http/cookiejar"
	"time"

	"github.com/coder/websocket"
)

// The outer socket goes to OpenSci. HTTP and its cookie jar belong to the
// host authenticated by the invitation, inside an independent TLS session.
func workspaceClient(wire, fingerprint string, der []byte) (*http.Client, error) {
	sum := sha256.Sum256(der)
	if hex.EncodeToString(sum[:]) != fingerprint {
		return nil, errors.New("workspace certificate does not match the invitation")
	}
	cert, err := x509.ParseCertificate(der)
	if err != nil {
		return nil, err
	}
	roots := x509.NewCertPool()
	roots.AddCert(cert)
	config := &tls.Config{RootCAs: roots, ServerName: "workspace.invalid", MinVersion: tls.VersionTLS13}
	t := &http.Transport{MaxIdleConnsPerHost: 8, IdleConnTimeout: 30 * time.Second,
		ResponseHeaderTimeout: 2 * time.Minute, DisableCompression: true}
	t.DialTLSContext = func(ctx context.Context, network, address string) (net.Conn, error) {
		if address != "workspace.invalid:443" {
			return nil, errors.New("unexpected workspace destination")
		}
		ws, _, err := websocket.Dial(ctx, wire, nil)
		if err != nil {
			return nil, err
		}
		stream := websocket.NetConn(context.Background(), ws, websocket.MessageBinary)
		ws.SetReadLimit(128 << 10)
		conn := tls.Client(stream, config.Clone())
		if err := conn.HandshakeContext(ctx); err != nil {
			ws.CloseNow()
			return nil, err
		}
		return conn, nil
	}
	jar, err := cookiejar.New(nil)
	return &http.Client{Transport: t, Jar: jar,
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}, err
}
