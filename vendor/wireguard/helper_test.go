package main

import (
	"bytes"
	"encoding/json"
	"io"
	"net"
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
			runHelper(&input, &output, func() { t.Error("unexpected parent watcher") })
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
		runHelper(in, out, func() {})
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
	socket, err := net.DialTimeout("tcp4", addr, time.Second)
	if err != nil {
		t.Fatal("helper proxy was not listening")
	}
	socket.Close()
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
