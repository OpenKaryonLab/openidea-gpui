# frozen_string_literal: true

require "rake/testtask"
require "shellwords"

# Let Rake load the project and invoke its normal prerequisites and task body.
# Replace only TestTask's child process so breakpoints stay in rdbg's process.
module OpenIdeaDebugTests
  def ruby(*)
    files = if ENV["TEST"] && File.file?(ENV["TEST"])
              [ENV["TEST"]]
            else
              file_list.to_a
            end
    ARGV.replace(Shellwords.split(option_list.to_s))
    $LOAD_PATH.unshift(*libs)
    flags = Shellwords.split(ruby_opts.join(" "))
    until flags.empty?
      flag = flags.shift
      case flag
      when /\A-I(.*)/
        dirs = $1.empty? ? flags.shift : $1
        $LOAD_PATH.unshift(*dirs.split(File::PATH_SEPARATOR))
      when /\A-r(.*)/
        require($1.empty? ? flags.shift : $1)
      end
    end
    files.each { |file| require File.expand_path(file) }
  end
end

Rake::TestTask.prepend(OpenIdeaDebugTests)
Rake.application.run
