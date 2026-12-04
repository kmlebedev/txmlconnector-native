//go:build ignore

// Oracle of the Rust host-zone tests: runs Go's own time zone code over the TZif files and
// writes expected_offsets.txt. Usage (from rust/testdata/zoneinfo): go run oracle/main.go
package main

import (
	"bytes"
	"encoding/binary"
	"fmt"
	"os"
	"time"
)

type scan struct {
	name     string
	file     string
	from, to string
	step     int64
}

var synthetic = [][2]string{
	{"std-only", "MSK-3"},
	{"us-dst", "EST5EDT,M3.2.0,M11.1.0"},
	{"quoted-name", "<+0330>-3:30"},
	{"southern", "AEST-10AEDT,M10.1.0,M4.1.0/3"},
	{"default-rules", "CET-1CEST"},
	{"julian", "EST5EDT,J60/2,J300"},
	{"doy", "XXX3YYY,45,300/1:30"},
	{"dst-offset", "XXX3YYY2:30,M3.5.0,M10.5.0/-1"},
	{"bad", "BAD"},
	{"v1-footer", "EST5EDT,M3.2.0,M11.1.0"},
	{"v3-quoted", "<+03>-3"},
}

// tzif builds a zone with no transitions and one zone of offset 777 s; the version byte picks
// the layout: 1 has only the 32-bit block, 2 and 3 an empty 32-bit block plus the 64-bit one.
func tzif(version byte, footer string) []byte {
	var b bytes.Buffer
	hdr := func(counts [6]uint32) {
		b.WriteString("TZif")
		if version == 1 {
			b.WriteByte(0)
		} else {
			b.WriteByte('0' + version)
		}
		b.Write(make([]byte, 15))
		for _, c := range counts {
			binary.Write(&b, binary.BigEndian, c)
		}
	}
	if version > 1 {
		hdr([6]uint32{})
	}
	// isutc, isstd, leap, time, type, char
	hdr([6]uint32{0, 0, 0, 0, 1, 4})
	binary.Write(&b, binary.BigEndian, int32(777)) // sentinel offset of zone 0
	b.WriteByte(0)
	b.WriteByte(0)
	b.WriteString("STD\x00")
	b.WriteString("\n" + footer + "\n")
	return b.Bytes()
}

func main() {
	var scans []scan
	for _, f := range []string{"Europe/Moscow"} {
		scans = append(scans, scan{"file:" + f, f, "2005-01-01", "2016-01-01", 600})
	}
	for _, f := range []string{"Europe/Berlin", "America/New_York", "Australia/Sydney"} {
		scans = append(scans, scan{"file:" + f, f, "2005-01-01", "2012-01-01", 600})
		scans = append(scans, scan{"future:" + f, f, "2036-06-01", "2042-01-01", 600})
	}
	for _, s := range synthetic {
		name := "synthetic/" + s[0] + ".tzif"
		version := byte(2)
		switch s[0] {
		case "v1-footer":
			version = 1
		case "v3-quoted":
			version = 3
		}
		if err := os.WriteFile(name, tzif(version, s[1]), 0o644); err != nil {
			panic(err)
		}
		scans = append(scans, scan{"syn:" + s[0], name, "2040-01-01", "2042-01-01", 600})
	}
	var out bytes.Buffer
	for _, s := range scans {
		data, err := os.ReadFile(s.file)
		if err != nil {
			panic(err)
		}
		loc, err := time.LoadLocationFromTZData(s.name, data)
		if err != nil {
			panic(err)
		}
		from, _ := time.Parse("2006-01-02", s.from)
		to, _ := time.Parse("2006-01-02", s.to)
		prev := int(1 << 30)
		for t := from.Unix(); t < to.Unix(); t += s.step {
			_, off := time.Unix(t, 0).In(loc).Zone()
			if off != prev {
				fmt.Fprintf(&out, "%s %d %d\n", s.name, t, off)
				prev = off
			}
		}
	}
	if err := os.WriteFile("expected_offsets.txt", out.Bytes(), 0o644); err != nil {
		panic(err)
	}
}
