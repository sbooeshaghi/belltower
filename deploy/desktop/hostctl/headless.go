package main

import (
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"strings"
	"time"
)

func engineID() (string, error) {
	id, err := output("info", "--format", "{{.ID}}")
	if err == nil && id != "" {
		return id, nil
	}
	var exit *exec.ExitError
	if errors.As(err, &exit) && strings.Contains(strings.ToLower(string(exit.Stderr)), "permission denied") {
		return "", errors.New("Docker denied access to this account. Check your local Docker context and socket permissions, then run docker info as this user. Sign in again if your group membership changed.")
	}
	return "", errors.New("Cannot reach the local Docker engine. Start Docker and check that docker info works as this user.")
}

func (h host) headlessStatus(phase string, started time.Time) status {
	if phase == "" {
		return status{Stage: "stopped"}
	}
	st := status{Stage: "starting", Managed: true}
	// A daemon restart can leave a receipt from the previous container process on disk.
	path := h.statusPath()
	if info, err := os.Stat(path); err == nil && !started.IsZero() && !info.ModTime().Before(started) {
		if err := readJSON(path, &st); err != nil {
			return status{Stage: "error", Message: "Cannot read the host's startup status.", Managed: true}
		}
	}
	if phase != "running" && st.Stage != "error" {
		st.Stage = "stopped"
	}
	if st.Stage == "online" {
		st.Workspace = h.workspace()
		if st.Workspace == "" {
			return status{Stage: "error", Message: "Cannot read the running host's certificate."}
		}
	}
	return st
}

func showHeadless(w io.Writer, st status) error {
	switch st.Stage {
	case "online":
		fmt.Fprintln(w, "Host is online.")
		fmt.Fprintln(w, "Open in Belltower:", "belltower://"+strings.TrimPrefix(st.Workspace, "https://"))
		fmt.Fprintln(w, "Continue in browser:", st.Workspace)
	case "approval":
		fmt.Fprintln(w, "Open this link on your own computer and approve the matching code with ORCID.")
		fmt.Fprintln(w, st.Approval)
		fmt.Fprintln(w, "Approval code:", st.Code)
	case "connecting":
		fmt.Fprintln(w, "Connecting to OpenSci…")
	case "starting":
		fmt.Fprintln(w, "Checking the workspace runtime…")
	case "stopped":
		fmt.Fprintln(w, "Host is stopped.")
	case "error":
		return errors.New(st.Message)
	default:
		return fmt.Errorf("Unrecognized host status %q.", st.Stage)
	}
	return nil
}

func (h host) runHeadless(action string, w io.Writer) error {
	if _, err := exec.LookPath("docker"); err != nil {
		return errors.New("Install Docker Engine and its CLI on the server, then run belltower host.")
	}
	if _, err := localEngine(); err != nil {
		return err
	}
	if action == "status" || action == "stop" {
		if _, err := engineID(); err != nil {
			return err
		}
		if action == "stop" {
			if err := h.stop(); err != nil {
				return err
			}
			fmt.Fprintln(w, "Host is stopped.")
			return nil
		}
		return showHeadless(w, h.status())
	}
	if action != "start" {
		return fmt.Errorf("Unknown host action %q.", action)
	}
	if _, err := h.start(); err != nil {
		return err
	}
	previous := status{}
	var deadline time.Time
	for {
		st := h.status()
		if st != previous {
			if st.Stage == "stopped" {
				return fmt.Errorf("The gateway exited during startup. Check docker logs %s.", h.name)
			}
			if err := showHeadless(w, st); err != nil || st.Stage == "online" {
				return err
			}
			previous = st
			deadline = time.Now().Add(90 * time.Second)
			if st.Stage == "approval" {
				deadline = time.Now().Add(11 * time.Minute)
			}
		}
		if time.Now().After(deadline) {
			return errors.New("The host has not connected yet. Run belltower host again to check setup.")
		}
		time.Sleep(time.Second)
	}
}
