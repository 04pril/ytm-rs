package main

import (
	"bufio"
	"encoding/json"
	"io"
)

type helperRequest struct {
	Operation string `json:"operation"`
	Profile   string `json:"profile"`
	User      string `json:"user"`
	Password  string `json:"password"`
}

type helperReply struct {
	OK      bool           `json:"ok"`
	Summary map[string]any `json:"summary,omitempty"`
	Port    int            `json:"port,omitempty"`
}

func runHelper(input io.Reader, output io.Writer, parentGone func()) {
	in := bufio.NewReader(input)
	out := json.NewEncoder(output)
	line, err := in.ReadBytes('\n')
	if err != nil {
		return
	}
	var req helperRequest
	if json.Unmarshal(line, &req) != nil {
		out.Encode(helperReply{})
		return
	}
	p, err := ParseProfile(req.Profile)
	if err != nil {
		out.Encode(helperReply{})
		return
	}
	switch req.Operation {
	case "inspect":
		out.Encode(helperReply{OK: true, Summary: p.Summary()})
	case "start":
		done := make(chan struct{})
		// Watch the parent even while resolving the WireGuard endpoint.
		go func() {
			io.Copy(io.Discard, in)
			parentGone()
			close(done)
		}()
		e, err := StartEngine(p, req.User, req.Password, EngineOptions{})
		if err != nil {
			out.Encode(helperReply{})
			return
		}
		defer e.Close()
		if out.Encode(helperReply{OK: true, Port: e.Port()}) == nil {
			<-done
		}
	default:
		out.Encode(helperReply{})
	}
}
