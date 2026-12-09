package main

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"encoding/pem"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func fixture(t *testing.T) host {
	t.Helper()
	root := t.TempDir()
	config := settings{Origin: "https://router.example", Version: strings.Repeat("a", 64)}
	data, err := json.Marshal(config)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, "runtime.json"), data, 0600); err != nil {
		t.Fatal(err)
	}
	h, err := load(root, filepath.Join(root, "Host data"))
	if err != nil {
		t.Fatal(err)
	}
	return h
}

func TestWorkspaceLinkAndGuestWithoutDocker(t *testing.T) {
	h := fixture(t)
	t.Setenv("PATH", t.TempDir())
	if st := h.status(); st.Stage != "new" || st.Managed {
		t.Fatal(st)
	}
	if _, err := os.Stat(h.dir); !os.IsNotExist(err) {
		t.Fatal("Guest startup created host data")
	}
	dir := filepath.Join(h.dir, "identity")
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	cert := []byte("test certificate bytes")
	if err := os.WriteFile(filepath.Join(dir, "host.pem"), pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: cert}), 0600); err != nil {
		t.Fatal(err)
	}
	expected := sha256.Sum256(cert)
	want := h.config.Origin + "/connect/" + hex.EncodeToString(expected[:]) + "/workspace"
	if st := h.status(); st.Workspace != want || st.Stage != "existing" || st.Managed {
		t.Fatal(st)
	}
}

func TestRequiresOriginalLocalEngineAndPrivateState(t *testing.T) {
	h := fixture(t)
	bin := t.TempDir()
	t.Setenv("PATH", bin)
	t.Setenv("DOCKER_CONTEXT", "")
	t.Setenv("DOCKER_HOST", "ssh://other.example")
	if _, err := h.start(); err == nil || !strings.Contains(err.Error(), "local Docker") {
		t.Fatal(err)
	}
	mock := "#!/bin/sh\ncase \"$1\" in info) echo new-engine ;; *) exit 1 ;; esac\n"
	if err := os.WriteFile(filepath.Join(bin, "docker"), []byte(mock), 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("DOCKER_HOST", "unix:///local-test.sock")
	if err := os.Mkdir(h.dir, 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(h.dir, "desktop-engine"), []byte("original-engine"), 0600); err != nil {
		t.Fatal(err)
	}
	if _, err := h.start(); err == nil || !strings.Contains(err.Error(), "original Docker") {
		t.Fatal(err)
	}
	if err := os.Chmod(h.dir, 0755); err != nil {
		t.Fatal(err)
	}
	if _, err := h.start(); err == nil || !strings.Contains(err.Error(), "private") {
		t.Fatal(err)
	}
}

func TestSavedContextForFinderLaunch(t *testing.T) {
	h := fixture(t)
	if err := os.Mkdir(h.dir, 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(h.dir, "desktop-context"), []byte("local-lean"), 0600); err != nil {
		t.Fatal(err)
	}
	for _, c := range []struct{ context, endpoint, want string }{
		{"", "", "local-lean"}, {"explicit", "", "explicit"}, {"", "unix:///override.sock", ""},
	} {
		t.Setenv("DOCKER_CONTEXT", c.context)
		t.Setenv("DOCKER_HOST", c.endpoint)
		if _, err := load(h.resources, h.dir); err != nil || os.Getenv("DOCKER_CONTEXT") != c.want {
			t.Fatalf("expected context %q after launch, got %q, error %v", c.want, os.Getenv("DOCKER_CONTEXT"), err)
		}
	}
}

func TestRejectsChangedBundledArchiveBeforeDockerLoad(t *testing.T) {
	h := fixture(t)
	t.Setenv("PATH", t.TempDir())
	h.config.ArchiveSHA = strings.Repeat("0", 64)
	if err := os.WriteFile(filepath.Join(h.resources, "runtime.tar.gz"), []byte("changed"), 0600); err != nil {
		t.Fatal(err)
	}
	if err := h.images(os.Stderr); err == nil || !strings.Contains(err.Error(), "checksum") {
		t.Fatal(err)
	}
}
