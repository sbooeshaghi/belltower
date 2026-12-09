package main

import (
	"bytes"
	"compress/gzip"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"encoding/pem"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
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

func TestHeadlessPermissionFailureBeforeEnrollment(t *testing.T) {
	h := fixture(t)
	h.headless = true
	bin := t.TempDir()
	t.Setenv("PATH", bin)
	t.Setenv("DOCKER_CONTEXT", "")
	t.Setenv("DOCKER_HOST", "unix:///local.sock")
	mock := "#!/bin/sh\necho 'permission denied while trying to connect to the docker API' >&2\nexit 1\n"
	if err := os.WriteFile(filepath.Join(bin, "docker"), []byte(mock), 0700); err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	if err := h.runHeadless("start", &out); err == nil || !strings.Contains(err.Error(), "docker info as this user") {
		t.Fatalf("expected an actionable Docker permission error, got %v", err)
	}
	if _, err := os.Stat(h.dir); !os.IsNotExist(err) || out.Len() > 0 {
		t.Fatal("A failed Docker check created host state or advertised a workspace.")
	}
}

func TestHeadlessStatusUsesCurrentProcessAndNeverPublishesDevicePort(t *testing.T) {
	h := fixture(t)
	h.headless = true
	args := " " + strings.Join(h.createArgs("1000:1000", "998", "engine"), " ") + " "
	if !strings.Contains(args, "/host.py headless ") || !strings.Contains(args, " --restart unless-stopped ") {
		t.Fatal(args)
	}
	if strings.Contains(args, "--publish") || strings.Contains(args, "--device") {
		t.Fatal("Headless host exposed a device endpoint.")
	}
	if err := os.Mkdir(h.dir, 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(h.statusPath(), []byte(`{"stage":"approval","code":"A001DE10"}`), 0600); err != nil {
		t.Fatal(err)
	}
	started := time.Now()
	if st := h.headlessStatus("running", started.Add(-time.Minute)); st.Stage != "approval" || st.Code != "A001DE10" {
		t.Fatal(st)
	}
	if st := h.headlessStatus("running", started.Add(time.Minute)); st.Stage != "starting" || st.Code != "" {
		t.Fatal("Stale approval after a Docker restart:", st)
	}
	if st := h.headlessStatus("exited", started.Add(-time.Minute)); st.Stage != "stopped" {
		t.Fatal(st)
	}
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

func TestSourceInstallUsesTheManifestRevision(t *testing.T) {
	h := fixture(t)
	t.Setenv("PATH", t.TempDir())
	var packed bytes.Buffer
	w := gzip.NewWriter(&packed)
	if _, err := w.Write([]byte("different build inputs")); err != nil {
		t.Fatal(err)
	}
	if err := w.Close(); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(h.resources, "source.tar.gz"), packed.Bytes(), 0600); err != nil {
		t.Fatal(err)
	}
	if err := h.images(os.Stderr); err == nil || !strings.Contains(err.Error(), "does not match") {
		t.Fatal("Started a build from mismatched source:", err)
	}
}

func TestHeadlessRespectsAnAlreadyRunningGateway(t *testing.T) {
	dir := t.TempDir()
	lock, err := lockHostSetup(dir)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { lock.Close() })
	if err := os.Link(lock.Name(), filepath.Join(dir, "gateway.lock")); err != nil {
		t.Fatal(err)
	}
	if err := checkGatewayLock(dir); err == nil || !strings.Contains(err.Error(), "original gateway") {
		t.Fatal("Did not detect the existing server:", err)
	}
	if err := lock.Close(); err != nil {
		t.Fatal(err)
	}
	if err := checkGatewayLock(dir); err != nil {
		t.Fatal(err)
	}
}
