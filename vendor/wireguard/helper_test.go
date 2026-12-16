package main

import (
	"bytes"
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/netip"
	"os"
	"os/exec"
	"strings"
	"testing"
	"time"

	"ytmuwg/internal/testpeer"
)

func TestHelperInspectAndReject(t *testing.T) {
	peer, err := testpeer.Start(testpeer.Options{})
	if err != nil {
		t.Fatal(err)
	}
	defer peer.Close()
	for _, test := range []struct {
		name, operation, profile string
		ok                       bool
	}{
		{"valid", "inspect", peer.ClientConfig, true},
		{"invalid", "inspect", "[Interface]\n", false},
		{"unknown operation", "other", peer.ClientConfig, false},
	} {
		t.Run(test.name, func(t *testing.T) {
			var input, output bytes.Buffer
			json.NewEncoder(&input).Encode(helperRequest{Operation: test.operation, Profile: test.profile})
			runHelper(&input, &output, func() { t.Error("unexpected parent watcher") }, EngineOptions{})
			var reply helperReply
			if err := json.Unmarshal(output.Bytes(), &reply); err != nil || reply.OK != test.ok {
				t.Fatal("unexpected inspect response")
			}
			if test.ok && (reply.Summary["endpoint"] == nil || reply.Summary["addresses"] == nil) {
				t.Fatal("missing non-secret profile summary")
			}
			for _, line := range strings.Split(peer.ClientConfig, "\n") {
				if key, found := strings.CutPrefix(line, "PrivateKey = "); found && bytes.Contains(output.Bytes(), []byte(key)) {
					t.Fatal("response disclosed a test key")
				}
			}
		})
	}
}

func TestHelperProxyClosesWithParentInput(t *testing.T) {
	peer, err := testpeer.Start(testpeer.Options{})
	if err != nil {
		t.Fatal(err)
	}
	defer peer.Close()
	in, parent := io.Pipe()
	output, out := io.Pipe()
	defer parent.Close()
	defer output.Close()
	exited := make(chan struct{})
	go func() {
		runHelper(in, out, func() {}, EngineOptions{})
		out.Close()
		close(exited)
	}()
	if err := json.NewEncoder(parent).Encode(helperRequest{
		Operation: "start", Profile: peer.ClientConfig, User: testUser, Password: testPass,
	}); err != nil {
		t.Fatal(err)
	}
	var reply helperReply
	if err := json.NewDecoder(output).Decode(&reply); err != nil || !reply.OK || reply.Port == 0 {
		t.Fatal("helper did not return a proxy port")
	}
	addr := (&net.TCPAddr{IP: net.IPv4(127, 0, 0, 1), Port: reply.Port}).String()
	root, err := x509.ParseCertificate(reply.Certificate)
	if err != nil {
		t.Fatal("helper did not return its TLS identity")
	}
	roots := x509.NewCertPool()
	roots.AddCert(root)
	socket, err := tls.DialWithDialer(&net.Dialer{Timeout: time.Second}, "tcp4", addr, &tls.Config{
		RootCAs: roots, ServerName: "localhost",
	})
	if err != nil {
		t.Fatal("helper proxy was not listening")
	}
	socket.SetDeadline(time.Now().Add(time.Second))
	socket.Write([]byte{5, 1, 2})
	var method [2]byte
	_, err = io.ReadFull(socket, method[:])
	socket.Close()
	if err != nil || method != [2]byte{5, 2} {
		t.Fatal("the pinned helper did not negotiate SOCKS password authentication")
	}
	parent.Close()
	select {
	case <-exited:
	case <-time.After(10 * time.Second):
		t.Fatal("helper stayed up after its parent closed stdin")
	}
	if socket, err := net.DialTimeout("tcp4", addr, time.Second); err == nil {
		socket.Close()
		t.Fatal("helper left its listener open")
	}
}

func TestStartSeparatesInvalidProfileFromUnavailableEndpoint(t *testing.T) {
	peer, err := testpeer.Start(testpeer.Options{})
	if err != nil {
		t.Fatal(err)
	}
	defer peer.Close()
	profile := strings.Replace(peer.ClientConfig, "Endpoint = 127.0.0.1:", "Endpoint = wg-endpoint.example:", 1)
	for _, tc := range []struct {
		profile string
		invalid bool
	}{
		{"[Interface]\n", true},
		{profile, false},
	} {
		input, writer := io.Pipe()
		writeDone := make(chan struct{})
		go func() {
			defer close(writeDone)
			json.NewEncoder(writer).Encode(helperRequest{Operation: "start", Profile: tc.profile, User: testUser, Password: testPass})
		}()
		var output bytes.Buffer
		runHelper(input, &output, func() {}, EngineOptions{Resolve: func(context.Context, string) ([]netip.Addr, error) {
			return nil, &net.DNSError{IsNotFound: true}
		}})
		writer.Close()
		<-writeDone
		var reply helperReply
		if err := json.Unmarshal(output.Bytes(), &reply); err != nil || reply.OK || reply.Invalid != tc.invalid {
			t.Fatal("startup didn't distinguish a bad profile from an unavailable endpoint")
		}
		if !tc.invalid && reply.Summary["endpoint"] != fmt.Sprintf("wg-endpoint.example:%d", peer.Port) {
			t.Fatal("startup did not return the validated profile summary on DNS failure")
		}
	}
}

func TestHelperExitsAfterParentIsKilled(t *testing.T) {
	const role = "YTM_WG_PROCESS_TEST"
	subprocess := func(kind string) *exec.Cmd {
		child := exec.Command(os.Args[0], "-test.run=^TestHelperExitsAfterParentIsKilled$")
		child.Env = append(os.Environ(), role+"="+kind)
		return child
	}
	switch os.Getenv(role) {
	case "helper":
		helperMain()
		os.Exit(0)
	case "parent":
		helper := subprocess("helper")
		helper.Stdout = os.Stdout
		input, err := helper.StdinPipe()
		if err != nil || helper.Start() != nil {
			os.Exit(2)
		}
		io.Copy(input, os.Stdin)
		input.Close()
		helper.Wait()
		os.Exit(0)
	}

	peer, err := testpeer.Start(testpeer.Options{})
	if err != nil {
		t.Fatal(err)
	}
	defer peer.Close()
	output, inherited, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	defer output.Close()
	parent := subprocess("parent")
	parent.Stdout = inherited
	in, err := parent.StdinPipe()
	if err != nil {
		inherited.Close()
		t.Fatal(err)
	}
	err = parent.Start()
	inherited.Close()
	if err != nil {
		t.Fatal(err)
	}
	defer func() {
		parent.Process.Kill()
		parent.Wait()
	}()
	if err := json.NewEncoder(in).Encode(helperRequest{
		Operation: "start", Profile: peer.ClientConfig, User: testUser, Password: testPass,
	}); err != nil {
		t.Fatal("could not send the test profile")
	}
	ready := make(chan bool, 1)
	exited := make(chan error, 1)
	go func() {
		decoder := json.NewDecoder(output)
		var reply helperReply
		ready <- decoder.Decode(&reply) == nil && reply.OK && reply.Port != 0
		_, err := io.Copy(io.Discard, output)
		exited <- err
	}()
	select {
	case ok := <-ready:
		if !ok {
			t.Fatal("helper did not start")
		}
	case <-time.After(20 * time.Second):
		t.Fatal("helper startup did not reply")
	}
	if err := parent.Process.Kill(); err != nil {
		t.Fatal(err)
	}
	select {
	case err := <-exited:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("helper still held stdout open after its parent was killed")
	}
}
