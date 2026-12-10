// TranslateRoute wrapper for the pinned MIT-licensed upstream DLX service.
package main

import (
    "bufio"
    "fmt"
    "io"
    "net"
    "net/http"
    "os"
    "strings"
    "time"

    "github.com/gin-gonic/gin"
    "github.com/OwO-Network/DLX/service"
)

func main() {
    // Parent sends an ephemeral token through a pipe and holds the pipe open.
    reader := bufio.NewReader(os.Stdin)
    token, err := reader.ReadString('\n')
    token = strings.TrimSpace(token)
    if err != nil || len(token) != 32 {
        os.Exit(2)
    }
    go func() {
        _, _ = io.Copy(io.Discard, reader)
        os.Exit(0) // parent stopped or crashed
    }()
    listener, err := net.Listen("tcp4", "127.0.0.1:0")
    if err != nil { os.Exit(2) }
    gin.SetMode(gin.ReleaseMode)
    router := service.Router(&service.Config{IP: "127.0.0.1", Token: token})
    handler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
        if r.URL.Path != "/translate" || r.Method != http.MethodPost {
            http.NotFound(w, r)
            return
        }
        r.Body = http.MaxBytesReader(w, r.Body, 2<<20)
        router.ServeHTTP(w, r)
    })
    server := &http.Server{Handler: handler, ReadHeaderTimeout: 5*time.Second}
    fmt.Printf("TRANSLATEROUTE_DLX_READY %d\n", listener.Addr().(*net.TCPAddr).Port)
    if err := server.Serve(listener); err != nil { os.Exit(1) }
}
