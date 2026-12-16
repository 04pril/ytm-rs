package main

import "os"

func main() {
	runHelper(os.Stdin, os.Stdout, func() { os.Exit(0) })
}
