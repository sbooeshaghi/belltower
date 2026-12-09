// The desktop app and headless launcher manage the same gateway and workspace images.
package main

import (
	"compress/gzip"
	"context"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"encoding/hex"
	"encoding/json"
	"encoding/pem"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"os/user"
	"path/filepath"
	"regexp"
	"runtime"
	"strconv"
	"strings"
	"time"
)

type settings struct {
	Origin     string `json:"origin"`
	Version    string `json:"version"`
	ArchiveSHA string `json:"archive_sha256"`
}
type status struct {
	Stage     string `json:"stage"`
	Workspace string `json:"workspace,omitempty"`
	Local     string `json:"local,omitempty"`
	Approval  string `json:"approval,omitempty"`
	Code      string `json:"code,omitempty"`
	Message   string `json:"message,omitempty"`
	Managed   bool   `json:"managed"`
}
type host struct {
	dir, resources, name, label string
	config                      settings
	headless                    bool
}

var hexPin = regexp.MustCompile(`^[0-9a-f]{64}$`)
var uuid = regexp.MustCompile(`^[0-9a-f]{8}-[0-9a-f-]{27}$`)
var contextName = regexp.MustCompile(`^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,127}$`)

func readJSON(path string, dest any) error {
	data, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	return json.Unmarshal(data, dest)
}
func load(resources, dir string) (host, error) {
	h := host{dir: dir, resources: resources}
	err := readJSON(filepath.Join(resources, "runtime.json"), &h.config)
	if err != nil {
		return h, err
	}
	u, err := url.Parse(h.config.Origin)
	if err != nil || u.Scheme != "https" || u.Host == "" || u.User != nil || u.Path != "" || u.RawQuery != "" || u.Fragment != "" || !hexPin.MatchString(h.config.Version) {
		return h, errors.New("Invalid bundled runtime configuration.")
	}
	sum := sha256.Sum256([]byte(dir))
	h.label = hex.EncodeToString(sum[:])
	h.name = "belltower-desktop-" + h.label[:12]
	// Launching from Finder has no terminal environment. Reuse this host's
	// saved local engine context unless the caller explicitly selects one.
	if os.Getenv("DOCKER_HOST") == "" && os.Getenv("DOCKER_CONTEXT") == "" {
		if saved, err := os.ReadFile(filepath.Join(dir, "desktop-context")); err == nil && contextName.Match(saved) {
			if err = os.Setenv("DOCKER_CONTEXT", string(saved)); err != nil {
				return h, err
			}
		}
	}
	return h, nil
}
func output(args ...string) (string, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	b, err := exec.CommandContext(ctx, "docker", args...).Output()
	return strings.TrimSpace(string(b)), err
}
func (h host) workspace() string {
	b, err := os.ReadFile(filepath.Join(h.dir, "identity", "host.pem"))
	if err != nil {
		return ""
	}
	block, _ := pem.Decode(b)
	if block == nil || block.Type != "CERTIFICATE" {
		return ""
	}
	hash := sha256.Sum256(block.Bytes)
	return fmt.Sprintf("%s/connect/%x/workspace", h.config.Origin, hash)
}
func (h host) inspect() (label, state, version string, started time.Time) {
	if _, err := localEngine(); err != nil {
		return
	}
	s, err := output("container", "inspect", "--format", `{{index .Config.Labels "org.belltower.desktop"}} {{.State.Status}} {{index .Config.Labels "org.belltower.runtime"}} {{.State.StartedAt}}`, h.name)
	parts := strings.Fields(s)
	if err == nil && len(parts) == 4 {
		started, _ = time.Parse(time.RFC3339Nano, parts[3])
		return parts[0], parts[1], parts[2], started
	}
	return
}

// The descriptor is private to the OS account. Confirm the running peer with
// its saved certificate before advertising a port, including after a restart.
func (h host) deviceEndpoint() string {
	var device struct {
		Port      int    `json:"port"`
		Token     string `json:"token"`
		Container bool   `json:"container"`
	}
	if readJSON(filepath.Join(h.dir, "desktop-device.json"), &device) != nil || len(device.Token) != 43 {
		return ""
	}
	port := device.Port
	if device.Container {
		binding, err := output("port", h.name, fmt.Sprintf("%d/tcp", port))
		if err != nil || !strings.HasPrefix(binding, "127.0.0.1:") {
			return ""
		}
		port, _ = strconv.Atoi(strings.TrimPrefix(binding, "127.0.0.1:"))
	}
	if port < 1 || port > 65535 {
		return ""
	}
	cert, err := os.ReadFile(filepath.Join(h.dir, "identity", "host.pem"))
	roots := x509.NewCertPool()
	if err != nil || !roots.AppendCertsFromPEM(cert) {
		return ""
	}
	origin := fmt.Sprintf("https://127.0.0.1:%d", port)
	client := http.Client{Timeout: 2 * time.Second, Transport: &http.Transport{
		DisableKeepAlives: true,
		TLSClientConfig:   &tls.Config{MinVersion: tls.VersionTLS13, RootCAs: roots, ServerName: "workspace.invalid"},
	}, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	req, _ := http.NewRequest("GET", origin+"/api/workspace", nil)
	req.Header.Set("Authorization", "Bearer "+device.Token)
	resp, err := client.Do(req)
	if err != nil {
		return ""
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return ""
	}
	return origin + "/workspace"
}

func (h host) status() status {
	label, phase, _, started := h.inspect()
	if label != "" && label != h.label {
		return status{Stage: "error", Message: "A different container already uses this host name."}
	}
	if h.headless {
		return h.headlessStatus(phase, started)
	}
	workspace := h.workspace()
	if local := h.deviceEndpoint(); local != "" {
		return status{Stage: "local", Local: local, Workspace: workspace, Managed: label == h.label && phase == "running"}
	}
	st := status{}
	_ = readJSON(filepath.Join(h.dir, "desktop-status.json"), &st)
	st.Workspace = workspace
	if phase == "running" || phase == "restarting" {
		st.Managed = true
		if st.Stage == "" || st.Stage == "local" {
			st.Stage = "connecting"
		}
		return st
	}
	if phase != "" {
		st.Managed = true
		if st.Stage != "error" && st.Stage != "external" {
			st.Stage = "stopped"
		}
		return st
	}
	if workspace != "" {
		return status{Stage: "existing", Workspace: workspace}
	}
	return status{Stage: "new"}
}
func (h host) isExternalOnline() bool {
	workspace := h.workspace()
	if workspace == "" {
		return false
	}
	u, _ := url.Parse(workspace)
	pin := strings.Split(u.Path, "/")[2]
	secret, err := os.ReadFile(filepath.Join(h.dir, "identity", "enrollment"))
	if err != nil {
		return false
	}
	req, _ := http.NewRequest("GET", h.config.Origin+"/connect/desktop/hosts/"+pin, nil)
	req.Header.Set("Authorization", "Bearer "+strings.TrimSpace(string(secret)))
	client := http.Client{Timeout: 5 * time.Second, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	res, err := client.Do(req)
	if err != nil {
		return false
	}
	defer res.Body.Close()
	var s struct {
		Online bool `json:"online"`
	}
	return res.StatusCode == 200 && json.NewDecoder(io.LimitReader(res.Body, 4096)).Decode(&s) == nil && s.Online
}
func localEngine() (string, error) {
	endpoint := os.Getenv("DOCKER_HOST")
	if endpoint == "" || os.Getenv("DOCKER_CONTEXT") != "" {
		var err error
		endpoint, err = output("context", "inspect", "--format", `{{(index .Endpoints "docker").Host}}`)
		if err != nil {
			return "", errors.New("Open Docker Desktop or start your local Docker engine, then try again.")
		}
	}
	if !strings.HasPrefix(endpoint, "unix:///") {
		return "", errors.New("Hosting requires a local Docker engine.")
	}
	socket := strings.TrimPrefix(endpoint, "unix://")
	if runtime.GOOS == "darwin" {
		socket = "/var/run/docker.sock"
	}
	return socket, nil
}
func (h host) tagged(kind string) string {
	return "belltower-desktop-" + kind + ":" + h.config.Version[:16]
}
func (h host) imageReady(tag string) bool {
	label, err := output("image", "inspect", "--format", `{{index .Config.Labels "org.belltower.runtime"}}`, tag)
	return err == nil && label == h.config.Version
}
func logged(log io.Writer, input io.Reader, args ...string) error {
	cmd := exec.Command("docker", args...)
	cmd.Stdin = input
	cmd.Stdout = log
	cmd.Stderr = log
	return cmd.Run()
}
func (h host) images(log io.Writer) error {
	hostTag, workerTag := h.tagged("host"), h.tagged("workspace")
	if h.imageReady(hostTag) && h.imageReady(workerTag) {
		return nil
	}
	if h.headless {
		fmt.Fprintln(os.Stderr, "Preparing the workspace runtime. Build and load progress:", h.setupLog())
	}
	if h.config.ArchiveSHA != "" {
		file, err := os.Open(filepath.Join(h.resources, "runtime.tar.gz"))
		if err != nil {
			return err
		}
		defer file.Close()
		hash := sha256.New()
		if _, err = io.Copy(hash, file); err != nil {
			return err
		}
		if hex.EncodeToString(hash.Sum(nil)) != h.config.ArchiveSHA {
			return errors.New("The bundled runtime failed its checksum. Reinstall Belltower and try again.")
		}
		if _, err = file.Seek(0, 0); err != nil {
			return err
		}
		if err = logged(log, file, "load"); err != nil {
			return errors.New("Docker could not load the bundled runtime. Check Docker disk space and the setup log.")
		}
	} else {
		file, err := os.Open(filepath.Join(h.resources, "source.tar.gz"))
		if err != nil {
			return err
		}
		defer file.Close()
		archive, err := gzip.NewReader(file)
		if err != nil {
			return err
		}
		hash := sha256.New()
		_, err = io.Copy(hash, archive)
		archive.Close()
		if err != nil || hex.EncodeToString(hash.Sum(nil)) != h.config.Version {
			return errors.New("The runtime source does not match the installed version. Reinstall Belltower and try again.")
		}
		for _, item := range []struct{ tag, path string }{{hostTag, "deploy/reference-host/Dockerfile"}, {workerTag, "containers/workspace/Dockerfile"}} {
			if h.imageReady(item.tag) {
				continue
			}
			if _, err := file.Seek(0, io.SeekStart); err != nil {
				return err
			}
			err = logged(log, file, "build", "--label", "org.belltower.runtime="+h.config.Version, "-t", item.tag, "-f", item.path, "-")
			if err != nil {
				return errors.New("Docker could not prepare the workspace runtime. Check free disk space and the setup log.")
			}
		}
	}
	if !h.imageReady(hostTag) || !h.imageReady(workerTag) {
		return errors.New("The installed images do not match this Belltower runtime.")
	}
	return nil
}
func (h host) start() (status, error) {
	st := h.status()
	if st.Local != "" {
		return st, nil
	}
	if label, phase, version, _ := h.inspect(); label == h.label && phase == "running" && version != h.config.Version {
		if h.headless {
			return st, errors.New("The previous host runtime is running. Run belltower host stop and then belltower host to update it.")
		}
		return st, errors.New("Stop hosting in Belltower → Hosting, then reopen the workspace to use the updated runtime.")
	}
	if st.Managed && (st.Stage == "online" || st.Stage == "approval" || st.Stage == "connecting") {
		return st, nil
	}
	if !h.headless && !st.Managed {
		if _, err := os.Stat(filepath.Join(h.dir, "access.sqlite")); err == nil && h.isExternalOnline() {
			return st, errors.New("The original gateway is running outside the app. Enable its desktop listener or stop it before starting this host.")
		}
	}
	socket, err := localEngine()
	if err != nil {
		return st, err
	}
	engine, err := engineID()
	if err != nil {
		return st, err
	}
	if err = os.MkdirAll(h.dir, 0700); err != nil {
		return st, err
	}
	info, err := os.Lstat(h.dir)
	if err != nil || !info.IsDir() || info.Mode().Perm()&0077 != 0 {
		return st, errors.New("The local host data directory must be private to your account.")
	}
	if h.headless {
		setup, err := lockHostSetup(h.dir)
		if err != nil {
			return st, err
		}
		defer setup.Close()
		_, phase, _, _ := h.inspect()
		if phase != "running" && phase != "restarting" {
			if err := checkGatewayLock(h.dir); err != nil {
				return st, err
			}
		}
	}
	idPath := filepath.Join(h.dir, "desktop-engine")
	if old, e := os.ReadFile(idPath); e == nil && string(old) != engine {
		return st, errors.New("Select this host’s original Docker engine to reopen its workspace files.")
	} else if e != nil && !errors.Is(e, os.ErrNotExist) {
		return st, e
	}
	entries, err := os.ReadDir(h.dir)
	if err != nil {
		return st, err
	}
	for _, f := range entries {
		if f.IsDir() && uuid.MatchString(f.Name()) {
			if _, e := os.Stat(filepath.Join(h.dir, f.Name(), "journal.sqlite")); e == nil {
				if _, e = output("volume", "inspect", "bt-space-"+f.Name()+"-files"); e != nil {
					return st, errors.New("The original workspace volume is missing from this Docker engine.")
				}
			}
		}
	}
	label, phase, version, _ := h.inspect()
	if label != "" && label != h.label {
		return st, errors.New("Existing container belongs to another installation.")
	}
	if phase == "running" || phase == "restarting" {
		return h.status(), nil
	}
	log, err := os.OpenFile(h.setupLog(), os.O_CREATE|os.O_TRUNC|os.O_WRONLY, 0600)
	if err != nil {
		return st, err
	}
	defer log.Close()
	if err = h.images(log); err != nil {
		return st, err
	}
	if phase != "" && version != h.config.Version {
		if _, err = output("rm", h.name); err != nil {
			return st, errors.New("Could not replace the stopped gateway.")
		}
		phase = ""
	}
	if phase == "" {
		mount := "type=bind,src=" + socket + ",dst=/run/desktop-engine.sock"
		gid, err := output("run", "--rm", "--network", "none", "--read-only", "--cap-drop", "ALL", "--mount", mount+",readonly", "--entrypoint", "stat", h.tagged("host"), "-c", "%g", "/run/desktop-engine.sock")
		if err != nil || !regexp.MustCompile(`^[0-9]+$`).MatchString(gid) {
			return st, errors.New("Docker cannot expose its local engine to the host gateway.")
		}
		account, err := user.Current()
		if err != nil {
			return st, err
		}
		uid := account.Uid + ":" + account.Gid
		security, err := output("info", "--format", "{{json .SecurityOptions}}")
		if err != nil {
			return st, err
		}
		if strings.Contains(security, "name=rootless") {
			uid = "0:0"
		}
		args := h.createArgs(uid, gid, mount)
		if err = logged(log, nil, args...); err != nil {
			return st, errors.New("Could not create the gateway. See the setup log.")
		}
	}
	if err = os.WriteFile(idPath, []byte(engine), 0600); err != nil {
		return st, err
	}
	if os.Getenv("DOCKER_HOST") == "" || os.Getenv("DOCKER_CONTEXT") != "" {
		if name, e := output("context", "show"); e == nil && contextName.MatchString(name) {
			if err = os.WriteFile(filepath.Join(h.dir, "desktop-context"), []byte(name), 0600); err != nil {
				return st, err
			}
		}
	}
	if !h.headless {
		if err = os.Remove(h.statusPath()); err != nil && !errors.Is(err, os.ErrNotExist) {
			return st, err
		}
	}
	if _, err = output("start", h.name); err != nil {
		return st, errors.New("Could not start the gateway. Check Docker and try again.")
	}
	return status{Stage: "connecting", Workspace: h.workspace(), Managed: true}, nil
}

func (h host) setupLog() string {
	if h.headless {
		return filepath.Join(h.dir, "host-setup.log")
	}
	return filepath.Join(h.dir, "desktop-setup.log")
}

func (h host) statusPath() string {
	if h.headless {
		return filepath.Join(h.dir, "headless-status.json")
	}
	return filepath.Join(h.dir, "desktop-status.json")
}

func (h host) createArgs(uid, gid, socketMount string) []string {
	args := []string{"create", "--name", h.name, "--label", "org.belltower.desktop=" + h.label,
		"--label", "org.belltower.runtime=" + h.config.Version, "--init", "--read-only", "--cap-drop", "ALL",
		"--security-opt", "no-new-privileges", "--user", uid, "--group-add", gid, "--tmpfs", "/tmp:rw,nosuid,nodev",
		"--mount", socketMount, "--mount", "type=bind,src=" + h.dir + ",dst=/state",
		"-e", "DOCKER_HOST=unix:///run/desktop-engine.sock", "-e", "HOME=/state", "-e", "BT_WORKSPACE_NETWORK=offline"}
	command := []string{"headless"}
	if h.headless {
		args = append(args, "--restart", "unless-stopped")
	} else {
		args = append(args, "--publish", "127.0.0.1::7427")
		command = []string{"desktop", "--device-port", "7427", "--device-container"}
	}
	args = append(args, h.tagged("host"), "python3", "/opt/belltower/deploy/routed-host/host.py")
	args = append(args, command...)
	return append(args, "--state", "/state", "--origin", h.config.Origin, "--server", "/usr/local/bin/bt-server",
		"--connection", "openrouter", "--image", h.tagged("workspace"))
}

func (h host) stop() error {
	label, phase, _, _ := h.inspect()
	if label != h.label {
		return errors.New("This installation does not manage that host.")
	}
	if phase == "running" || phase == "restarting" {
		_, err := output("stop", "--time", "8", h.name)
		return err
	}
	return nil
}

func main() {
	if len(os.Args) != 4 {
		fmt.Fprintln(os.Stderr, "Usage: desktop-host status|start|stop RESOURCE_DIR STATE_DIR")
		os.Exit(2)
	}
	action, headless := strings.CutPrefix(os.Args[1], "headless-")
	dir := os.Args[3]
	if headless {
		dir = filepath.Clean(dir)
	}
	h, err := load(os.Args[2], dir)
	if headless {
		h.headless = true
		if err == nil {
			h.name = "belltower-host-" + h.label[:12]
			err = h.runHeadless(action, os.Stdout)
		}
		if err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		return
	}
	st := status{}
	if err == nil {
		switch os.Args[1] {
		case "status":
			st = h.status()
		case "start":
			st, err = h.start()
		case "stop":
			err = h.stop()
			st = h.status()
		default:
			err = errors.New("Unknown host action.")
		}
	}
	if err != nil {
		st.Stage = "error"
		st.Message = err.Error()
	}
	json.NewEncoder(os.Stdout).Encode(st)
	if err != nil {
		os.Exit(1)
	}
}
