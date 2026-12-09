//go:build linux || darwin

package main

import (
	"errors"
	"os"
	"path/filepath"
	"syscall"
)

func lockHostSetup(dir string) (*os.File, error) {
	lock, err := os.OpenFile(filepath.Join(dir, "host-setup.lock"), os.O_CREATE|os.O_RDWR, 0600)
	if err != nil {
		return nil, err
	}
	if err := syscall.Flock(int(lock.Fd()), syscall.LOCK_EX); err != nil {
		lock.Close()
		return nil, err
	}
	return lock, nil
}

func checkGatewayLock(dir string) error {
	lock, err := os.Open(filepath.Join(dir, "gateway.lock"))
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	defer lock.Close()
	err = syscall.Flock(int(lock.Fd()), syscall.LOCK_EX|syscall.LOCK_NB)
	if errors.Is(err, syscall.EWOULDBLOCK) {
		return errors.New("The original gateway is running. Stop its serving process when ready, then run belltower host with the same state directory.")
	}
	return err
}
