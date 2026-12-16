package main

import (
	"bufio"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/json"
	"io"
	"math/big"
	"net"
	"os"
	"time"
)

type helperRequest struct {
	Operation string `json:"operation"`
	Profile   string `json:"profile"`
	User      string `json:"user"`
	Password  string `json:"password"`
}

type helperReply struct {
	OK          bool           `json:"ok"`
	Summary     map[string]any `json:"summary,omitempty"`
	Port        int            `json:"port,omitempty"`
	Certificate []byte         `json:"certificate,omitempty"`
	Invalid     bool           `json:"invalid,omitempty"`
}

func helperMain() {
	runHelper(os.Stdin, os.Stdout, func() { os.Exit(0) }, EngineOptions{})
}

func runHelper(input io.Reader, output io.Writer, parentGone func(), options EngineOptions) {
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
		out.Encode(helperReply{Invalid: true})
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
		reply := helperReply{Summary: p.Summary()}
		config, cert, err := helperIdentity()
		if err != nil {
			out.Encode(reply)
			return
		}
		options.WrapListener = func(l net.Listener) net.Listener { return tls.NewListener(l, config) }
		e, err := StartEngine(p, req.User, req.Password, options)
		if err != nil {
			out.Encode(reply)
			return
		}
		defer e.Close()
		reply.OK, reply.Port, reply.Certificate = true, e.Port(), cert
		if out.Encode(reply) == nil {
			<-done
		}
	default:
		out.Encode(helperReply{})
	}
}

func helperIdentity() (*tls.Config, []byte, error) {
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		return nil, nil, err
	}
	now := time.Now()
	template := &x509.Certificate{
		SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: "localhost"}, DNSNames: []string{"localhost"},
		NotBefore: now.Add(-24 * time.Hour), NotAfter: now.AddDate(10, 0, 0),
		KeyUsage:              x509.KeyUsageDigitalSignature | x509.KeyUsageCertSign,
		ExtKeyUsage:           []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
		BasicConstraintsValid: true, IsCA: true,
	}
	cert, err := x509.CreateCertificate(rand.Reader, template, template, &key.PublicKey, key)
	if err != nil {
		return nil, nil, err
	}
	config := &tls.Config{MinVersion: tls.VersionTLS12, Certificates: []tls.Certificate{{Certificate: [][]byte{cert}, PrivateKey: key}}}
	return config, cert, nil
}
