//go:build !linux && !darwin

package main

import (
	"errors"
	"os"
)

var errHostSetup = errors.New("Headless hosting requires a Linux server.")

func lockHostSetup(string) (*os.File, error) { return nil, errHostSetup }
func checkGatewayLock(string) error          { return errHostSetup }
