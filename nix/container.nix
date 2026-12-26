{
  pkgs,
  proton,
  server,
}:

let
  home = "/var/lib/proton";
  root = pkgs.buildEnv {
    name = "proton-cli-mcp-container-root";
    paths = [
      server
      proton
    ];
    pathsToLink = [ "/bin" ];
  };
in
pkgs.dockerTools.buildLayeredImage {
  name = "proton-cli-mcp";
  tag = server.version;
  contents = [
    root
    pkgs.tzdata
  ];

  fakeRootCommands = ''
    install -d -m 0700 -o 10001 -g 10001 .${home}
    install -d -m 1777 ./tmp
    install -d ./etc ./usr/share
    printf 'proton:x:10001:10001:Proton MCP:${home}:/sbin/nologin\n' > ./etc/passwd
    printf 'proton:x:10001:\n' > ./etc/group
    ln -s /share/zoneinfo ./usr/share/zoneinfo
  '';

  config = {
    User = "10001:10001";
    WorkingDir = home;
    Entrypoint = [ "/bin/proton-cli-mcp" ];
    Cmd = [
      "--http"
      "0.0.0.0:8750"
    ];
    Env = [
      "HOME=${home}"
      "XDG_CONFIG_HOME=${home}/config"
      "XDG_DATA_HOME=${home}/data"
      "XDG_STATE_HOME=${home}/state"
      "XDG_CACHE_HOME=${home}/cache"
      "SSL_CERT_FILE=${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt"
      "PROTON_NO_UPDATE_CHECK=1"
      "PROTON_MCP_HTTP_HOST=127.0.0.1:8750"
    ];
    ExposedPorts."8750/tcp" = { };
    Volumes.${home} = { };
  };
}
